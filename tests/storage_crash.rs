#![cfg(feature = "tokio")]

use std::{cell::RefCell, num::NonZeroUsize, rc::Rc};
use verificable::testing::{
    cases::{Cases, Config, Failure, Interruption, ReplayError, Status},
    fault::{Action, Error, Plan},
    schedule::{self, Limits, Outcome},
    sim,
    storage::{Crash, Log},
};

type Saved = Failure<(), sim::Step, sim::Failure, sim::State>;

fn legacy(_: &()) -> sim::Runtime {
    sim::Runtime::new(async {
        let mut log = Log::restart(b"A");
        let mut faults = Plan::new().injector().unwrap();
        log.append(&mut faults, "write", b"BC").unwrap();
        sim::observe(format!("{log:?}"));
        sim::task::yield_now().await;
        let restarted = Log::restart(log.crash());
        sim::observe(format!("{restarted:?}"));
        faults.finish().unwrap();
        Err("lost suffix".into())
    })
}

#[test]
fn the_original_crash_recording_still_replays() {
    // Captured on 8ba22e1, including Log's original Debug representation.
    let text = r#"cases-v1 2366620212edf0ba247a9807de5aadf167c81c76a040a93658b2e4bd0f9837e4
["legacy",null,0,0,null,false,[[[{"Poll":0}],{"Poll":0}],[[{"Poll":0}],{"Poll":0}]],[{"now":{"secs":0,"nanos":0},"events":[]},{"now":{"secs":0,"nanos":0},"events":[]},{"now":{"secs":0,"nanos":0},"events":[{"Observed":"Log { durable: [65], pending: [66, 67] }"},{"Yield":0},{"Wake":0}]},{"now":{"secs":0,"nanos":0},"events":[{"Observed":"Log { durable: [65], pending: [] }"}]}],{"Root":"lost suffix"}]"#;
    let saved = Saved::decode(text).unwrap();
    saved
        .replay_for("legacy", &(), legacy, sim::Runtime::state)
        .unwrap();
    assert_eq!(saved.encode().unwrap(), text);
}

fn blocks(bytes: usize) -> Crash {
    Crash::Blocks(NonZeroUsize::new(bytes).unwrap())
}

async fn image(crash: Crash, last: &[u8]) -> Vec<u8> {
    let mut log = Log::restart(b"A");
    let mut faults = Plan::new().injector().unwrap();
    for bytes in [b"abc".as_slice(), b"", last] {
        assert_eq!(log.append(&mut faults, "w", bytes).unwrap(), bytes.len());
    }
    faults.finish().unwrap();
    log.crash_with(crash).await
}

#[test]
fn independent_prefixes_keep_the_original_offsets_and_replay_every_failure() {
    // With two-byte blocks each three-byte write can keep 0, 2 or 3 bytes.
    // The second starts at byte four regardless of the first choice.
    let expected: &[&[u8]] = &[
        b"A",
        b"A\0\0\0de",
        b"A\0\0\0def",
        b"Aab",
        b"Aab\0de",
        b"Aab\0def",
        b"Aabc",
        b"Aabcde",
        b"Aabcdef",
    ];
    let images = Rc::new(RefCell::new(Vec::new()));
    let start = || {
        let images = images.clone();
        sim::Runtime::new(async move {
            let bytes = image(blocks(2), b"def").await;
            images.borrow_mut().push(bytes);
            Err("inspect".into())
        })
    };
    let mut index = 0;
    let search = schedule::explore_with(start, |model, run| {
        assert_eq!(
            run.outcome,
            Outcome::Failed(sim::Failure::Root("inspect".into()))
        );
        let mut fresh = start();
        assert_eq!(schedule::replay(&mut fresh, &run.trace), *run);
        assert_eq!(model.state(), fresh.state());
        let choices: Vec<_> = run
            .trace
            .iter()
            .filter_map(|d| match d.chosen {
                sim::Step::Choose { branch, .. } => Some((d.runnable.len(), branch)),
                _ => None,
            })
            .collect();
        assert_eq!(choices, [(3, index / 3), (3, index % 3)]);
        assert_eq!(images.take(), [expected[index], expected[index]]);
        index += 1;
    });
    assert!(search.exhaustive());
    assert_eq!((search.paths, search.failures, index), (9, 9, 9));
}

#[test]
fn a_different_prefix_policy_or_surviving_byte_invalidates_the_case() {
    let run = |crash, last: &'static [u8]| {
        move |_: &()| {
            sim::Runtime::new(async move {
                if image(crash, last).await.len() == 6 {
                    return Err("partial receipt".into());
                }
                Ok(())
            })
        }
    };
    let start = run(blocks(2), b"def");
    let report = Cases::fixed([()]).check("partial", start, sim::Runtime::state);
    assert_eq!((report.status, report.failures), (Status::Failed, 3));
    let saved = Saved::decode(&report.first_failure.unwrap().encode().unwrap()).unwrap();
    saved.replay("partial", start, sim::Runtime::state).unwrap();
    // No explicit observation in the application. Both runs still fail.
    assert!(matches!(
        saved.replay("partial", run(blocks(2), b"Def"), sim::Runtime::state),
        Err(ReplayError::States)
    ));
    assert!(matches!(
        saved.replay("partial", run(blocks(1), b"def"), sim::Runtime::state),
        Err(ReplayError::Schedule(_))
    ));
}

#[test]
fn a_failed_sync_keeps_short_writes_eligible_and_a_lost_reply_commits_them() {
    for retry in [false, true] {
        let seen = Rc::new(RefCell::new(Vec::new()));
        let report = Cases::fixed([()]).check(
            "sync",
            |_| {
                let seen = seen.clone();
                sim::Runtime::new(async move {
                    let mut plan = Plan::new()
                        .on("w", 1, Action::Fail)
                        .on("w", 2, Action::PartialWrite(3))
                        .on("sync", 2, Action::Fail);
                    if retry {
                        plan = plan.on("sync", 3, Action::LoseResponse);
                    }
                    let mut faults = plan.sim_injector().unwrap();
                    let mut log = Log::default();
                    log.append(&mut faults, "header", b"A").unwrap();
                    log.sync(&mut faults, "sync").unwrap();
                    assert!(matches!(
                        log.append(&mut faults, "w", b"lost"),
                        Err(Error::Injected)
                    ));
                    assert_eq!(log.append(&mut faults, "w", b"abcd").unwrap(), 3);
                    assert!(matches!(
                        log.sync(&mut faults, "sync"),
                        Err(Error::Injected)
                    ));
                    if retry {
                        assert!(matches!(
                            log.sync(&mut faults, "sync"),
                            Err(Error::ResponseLost)
                        ));
                    }
                    faults.finish().unwrap();
                    let bytes = log.crash_with(blocks(2)).await;
                    seen.borrow_mut().push(bytes.clone());
                    assert_eq!(
                        Log::restart(bytes.clone()).crash_with(blocks(1)).await,
                        bytes
                    );
                    Ok(())
                })
            },
            sim::Runtime::state,
        );
        assert_eq!(report.status, Status::Passed);
        let expected: &[&[u8]] = if retry {
            &[b"Aabc"]
        } else {
            &[b"A", b"Aab", b"Aabc"]
        };
        assert_eq!(seen.take(), expected);
    }
}

#[test]
fn explicit_loss_is_a_single_path_and_the_limits_never_give_a_false_pass() {
    let check = |crash, limits| {
        Cases::fixed([()])
            .with(Config {
                limits,
                ..Config::single()
            })
            .check(
                "budget",
                |_| {
                    sim::Runtime::new(async move {
                        let bytes = image(crash, b"def").await;
                        if crash == Crash::LoseAll {
                            assert_eq!(bytes, b"A");
                        }
                        Ok(())
                    })
                },
                sim::Runtime::state,
            )
    };
    let loss = check(Crash::default(), Limits::default());
    assert_eq!(
        (loss.status, loss.paths, loss.steps),
        (Status::Passed, 1, 1)
    );

    let limits = Limits {
        paths: 4,
        samples: 3,
        steps: 5,
    };
    let sampled = check(blocks(2), limits);
    assert_eq!(
        (sampled.status, sampled.paths, sampled.samples),
        (Status::Sampled, 7, 3)
    );
    for (limits, why) in [
        (
            Limits {
                samples: 0,
                ..limits
            },
            Interruption::PathLimit,
        ),
        (Limits { steps: 4, ..limits }, Interruption::StepLimit),
        (Limits { steps: 0, ..limits }, Interruption::Budget),
    ] {
        let report = check(blocks(2), limits);
        assert_eq!(
            (report.status, report.interruption),
            (Status::Interrupted, Some(why))
        );
    }
}

#[test]
fn large_prefix_ranges_split_without_losing_or_repeating_an_outcome() {
    let seen = Rc::new(RefCell::new(Vec::new()));
    for (size, count) in [(1, 257), (usize::MAX, 2)] {
        let search = schedule::explore_with(
            || {
                let seen = seen.clone();
                sim::Runtime::new(async move {
                    let mut log = Log::default();
                    let mut faults = Plan::new().injector().unwrap();
                    log.append(&mut faults, "w", &[1; 256]).unwrap();
                    faults.finish().unwrap();
                    let bytes = log.crash_with(blocks(size)).await;
                    seen.borrow_mut().push(bytes.len());
                    Ok(())
                })
            },
            |_, run| {
                assert_eq!(run.outcome, Outcome::Complete);
                assert!(run.trace.iter().all(|d| d.runnable.len() <= 256));
            },
        );
        assert!(search.exhaustive());
        assert_eq!(search.paths, count);
        assert_eq!(
            seen.take(),
            (0..=256).step_by(size.min(256)).collect::<Vec<_>>()
        );
    }
}

#[test]
fn a_sampled_failure_replays_without_the_seed() {
    let start = |_: &()| {
        sim::Runtime::new(async {
            if image(blocks(3), b"def").await == b"Aabcdef" {
                return Err("all survived".into());
            }
            Ok(())
        })
    };
    let (report, sampling) = Cases::fixed([()])
        .with(Config {
            limits: Limits {
                paths: 1,
                samples: 3,
                steps: 5,
            },
            ..Config::single()
        })
        .check_with_sampling("sample", start, sim::Runtime::state);
    assert_eq!(
        (report.status, report.paths, report.samples),
        (Status::Failed, 4, 3)
    );
    assert_eq!(sampling.seeded_samples, 1);
    let saved = Saved::decode(&report.first_failure.unwrap().encode().unwrap()).unwrap();
    assert_eq!(saved.kind(), &sim::Failure::Root("all survived".into()));
    saved.replay("sample", start, sim::Runtime::state).unwrap();
}

#[test]
fn changing_the_kept_byte_count_with_the_same_choices_rejects_replay() {
    // Both sizes give three choices. The middle one now keeps ABC instead of AB.
    let start = |size| {
        move |_: &()| {
            sim::Runtime::new(async move {
                let mut log = Log::default();
                let mut faults = Plan::new().injector().unwrap();
                log.append(&mut faults, "w", b"ABCD").unwrap();
                faults.finish().unwrap();
                if (1..4).contains(&log.crash_with(blocks(size)).await.len()) {
                    return Err("short".into());
                }
                Ok(())
            })
        }
    };
    let run = |size| {
        Cases::fixed([()])
            .check("prefix", start(size), sim::Runtime::state)
            .first_failure
            .unwrap()
    };
    let original = run(2);
    let changed = run(3);
    assert_eq!(original.trace(), changed.trace());
    assert_eq!(original.kind(), changed.kind());
    assert!(matches!(
        original.replay("prefix", start(3), sim::Runtime::state),
        Err(ReplayError::States)
    ));
}
