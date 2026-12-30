use super::*;
use crate::testing::schedule::{Mismatch, Model};
use std::cell::Cell;

mod required;
mod sampling;

#[derive(Debug)]
struct Bits {
    input: u64,
    left: usize,
    bits: u64,
    fail: Option<u64>,
}

impl Bits {
    fn new(input: &u64) -> Self {
        Self {
            input: *input,
            left: 2,
            bits: 0,
            fail: None,
        }
    }

    fn bad(input: &u64) -> Self {
        Self {
            fail: Some(2),
            ..Self::new(input)
        }
    }

    fn snapshot(&self) -> (u64, usize, u64) {
        (self.input, self.left, self.bits)
    }
}

impl Model for Bits {
    type Id = u8;
    type Failure = u8;

    fn runnable(&self) -> Option<Vec<u8>> {
        (self.left != 0).then(|| vec![1, 0, 1])
    }

    fn step(&mut self, id: u8) -> Result<(), u8> {
        self.bits = (self.bits << 1) | u64::from(id);
        self.left -= 1;
        if self.left == 0
            && self
                .fail
                .is_some_and(|bits| self.bits == bits || self.input <= 1)
        {
            return Err(if self.input == 0 { 9 } else { 7 });
        }
        Ok(())
    }
}

#[test]
fn boundary_and_dependent_draws_use_one_seed_and_one_batch() {
    let pairs = Cases::any::<(u64, u64)>().seed(Seed::Random).prepare();
    let inputs = pairs.inputs().copied().collect::<Vec<_>>();
    assert_eq!(inputs.len(), 32);
    let m = u64::MAX;
    assert_eq!(
        inputs[..6],
        [(0, 0), (m, m), (1, 1), (m - 1, m - 1), (0, m), (m, 0)]
    );
    let fixed = Cases::any::<(u64, u64)>().seed(pairs.seed).prepare();
    assert!(fixed.plans().eq(pairs.plans()));
    let other = Cases::any::<(u64, u64)>().seed(pairs.seed ^ 1).prepare();
    assert!(other.inputs().skip(6).ne(pairs.inputs().skip(6)));

    let calls = Cell::new(0);
    let batch = Cases::generate(|g| {
        calls.set(calls.get() + 1);
        let n = g.any::<u64>();
        (n, g.number(n), g.number(0))
    })
    .requires(|&(n, _, _)| n > 0)
    .prepare();
    assert_eq!(batch.seed, 0);
    assert!(batch.rejected > 0);
    assert_eq!(batch.inputs().len(), 32);
    assert!(batch.inputs().all(|&(n, i, z)| n > 0 && i <= n && z == 0));
    assert!(batch.plans().eq(batch.plans()));
    for _ in 0..2 {
        let result = batch.check("bits", |(n, _, _)| Bits::new(n), Bits::snapshot);
        assert_eq!(result.status, Status::Sampled);
        assert_eq!((result.inputs, result.paths, result.samples), (32, 128, 0));
    }
    assert_eq!(calls.get(), batch.attempts);
    let tiny = Cases::any::<(bool, bool)>().prepare();
    assert_eq!(tiny.inputs().len(), 4);
    assert!(!tiny.exhausted);
}

#[test]
fn fixed_and_generated_inputs_share_execution_but_report_different_coverage() {
    let batch = Cases::fixed([2, 2, 3]).seed(u64::MAX).prepare();
    assert!(batch.inputs().copied().eq([2, 2, 3]));
    assert!(batch.plans().map(|p| p.seed).eq([u64::MAX, 0, 1]));
    let result = batch.check("bits", Bits::new, Bits::snapshot);
    assert_eq!(result.status, Status::Passed);
    assert_eq!((result.paths, result.steps), (12, 24));
    let large = |n: &u64| Bits {
        left: 7,
        ..Bits::new(n)
    };
    let single = Cases::fixed([1]).check("bits", large, Bits::snapshot);
    assert_eq!((single.status, single.paths), (Status::Passed, 128));
    let sampled = batch.check("bits", large, Bits::snapshot);
    assert_eq!(sampled.status, Status::Sampled);
    assert_eq!((sampled.paths, sampled.samples), (3 * 80, 3 * 16));
    assert_eq!(sampled, batch.check("bits", large, Bits::snapshot));
}

#[test]
fn empty_filtered_and_duplicate_inputs_never_manufacture_a_pass() {
    let check = |cases: Cases<'_, u64>| cases.check("bits", Bits::new, Bits::snapshot);
    assert_eq!(check(Cases::fixed([])).status, Status::Empty);
    let empty = Config {
        cases: 0,
        ..Config::default()
    };
    assert_eq!(check(Cases::any().with(empty)).status, Status::Empty);
    let denied = check(Cases::fixed([1, 2]).requires(|_| false));
    assert_eq!(
        (denied.status, denied.rejected, denied.paths),
        (Status::Exhausted, 2, 0)
    );
    let config = Config {
        cases: 2,
        attempts: 5,
        ..Config::default()
    };
    let never = check(Cases::any().with(config).requires(|_| false));
    assert_eq!(
        (never.status, never.rejected, never.attempts),
        (Status::Exhausted, 5, 5)
    );
    let one = check(Cases::generate(|_| 42).with(config));
    assert_eq!(
        (one.status, one.duplicates, one.paths),
        (Status::Exhausted, 4, 4)
    );
    let some = check(Cases::fixed([0, 1, 2]).requires(|&n| n > 0));
    assert_eq!(
        (some.status, some.inputs, some.rejected),
        (Status::Passed, 2, 1)
    );
    let capped = check(Cases::fixed(vec![1; 6]).with(config));
    assert_eq!((capped.status, capped.inputs), (Status::Exhausted, 5));
}

#[test]
fn every_reserved_input_path_and_step_fits_even_for_extreme_settings() {
    for n in 0..7 {
        for max_paths in [0, 1, 5, 17, usize::MAX] {
            for max_steps in [0, 3, 18, 250, usize::MAX] {
                for width in [0, 1, 5, usize::MAX] {
                    let limits = Limits {
                        paths: width,
                        samples: width,
                        steps: width,
                    };
                    let config = Config {
                        limits,
                        max_paths,
                        max_steps,
                        ..Config::default()
                    };
                    let batch = Cases::fixed(vec![1; n]).with(config).prepare();
                    let mut paths = 0;
                    let mut steps = 0;
                    for plan in batch.plans() {
                        let limits = plan.limits;
                        let slots = limits.paths + limits.samples;
                        assert!(slots > 0 && limits.steps > 0);
                        paths += slots;
                        steps += slots * limits.steps;
                    }
                    assert!(paths <= max_paths && steps <= max_steps);
                }
            }
        }
    }
}

#[test]
fn global_caps_cover_interrupted_paths_too() {
    let config = Config {
        limits: Limits {
            paths: 4,
            samples: 0,
            steps: 2,
        },
        max_paths: 4,
        max_steps: 8,
        ..Config::default()
    };
    let check = |config| {
        Cases::fixed([5])
            .with(config)
            .check("bits", Bits::new, Bits::snapshot)
    };
    assert_eq!(check(config).status, Status::Passed);
    for (max_paths, max_steps, paths, steps) in [
        (0, 8, 0, 0),
        (4, 0, 0, 0),
        (3, 8, 3, 6),
        (4, 1, 1, 1),
        (4, 6, 3, 6),
    ] {
        let found = check(Config {
            max_paths,
            max_steps,
            ..config
        });
        assert_eq!(found.status, Status::Interrupted);
        assert_eq!((found.paths, found.steps), (paths, steps));
    }
}

#[test]
fn an_external_failure_or_tool_error_is_not_a_passing_prefix() {
    let batch = Cases::fixed([1u64, 2]).prepare();
    let normal = || Execution::<String> {
        paths: 4,
        samples: 0,
        steps: 8,
        exhaustive: true,
        interrupted: false,
        interruption: None,
        failures: 0,
        first_failure: None,
    };
    let all = batch.run(|_| Ok(normal()));
    assert_eq!((all.status, all.paths), (Status::Passed, 8));
    let error = batch.run(|plan| match plan.input {
        1 => Ok(normal()),
        _ => Err("export failed".into()),
    });
    assert_eq!((error.status, error.paths), (Status::Error, 4));
    assert_eq!(error.error.as_deref(), Some("export failed"));
    let over = batch.run(|_| {
        Ok(Execution {
            paths: 81,
            ..normal()
        })
    });
    assert_eq!(over.status, Status::Error);
    let invalid = batch.run(|_| {
        Ok(Execution {
            failures: 1,
            ..normal()
        })
    });
    assert_eq!(invalid.status, Status::Error);
    let empty = batch.run(|_| {
        Ok(Execution {
            paths: 0,
            steps: 0,
            ..normal()
        })
    });
    assert_eq!(empty.status, Status::Empty);
    let interrupted = batch.run(|_| {
        Ok(Execution {
            exhaustive: false,
            interrupted: true,
            ..normal()
        })
    });
    assert_eq!(interrupted.status, Status::Interrupted);
    assert_eq!(interrupted.interruption, Some(Interruption::External));
    let sampled = |paths, samples| {
        batch.run(|_| {
            Ok(Execution {
                exhaustive: false,
                paths,
                samples,
                ..normal()
            })
        })
    };
    assert_eq!(sampled(4, 1).status, Status::Interrupted);
    assert_eq!(sampled(65, 1).status, Status::Interrupted);
    assert_eq!(sampled(80, 16).status, Status::Sampled);
    let bad = batch.run(|_| {
        Ok(Execution {
            failures: 1,
            first_failure: Some("trace".into()),
            ..normal()
        })
    });
    assert_eq!(bad.status, Status::Failed);
    assert_eq!(bad.first_failure.as_deref(), Some("trace"));
}

type Saved = Failure<u64, u8, u8, (u64, usize, u64)>;

#[test]
fn input_and_order_shrink_together_with_matching_kind_and_separate_original() {
    let draws = Cell::new(0);
    let starts = Cell::new(0);
    let report = Cases::generate(|g| {
        draws.set(draws.get() + 1);
        g.number(u64::MAX)
    })
    .requires(|&n| n > 0)
    .seed(Seed::Random)
    .check(
        "bits-v1",
        |n| {
            starts.set(starts.get() + 1);
            assert!(*n > 0);
            Bits::bad(n)
        },
        Bits::snapshot,
    );
    assert_eq!(report.status, Status::Failed);
    assert!(draws.get() <= report.attempts + report.shrink.attempts);
    assert_eq!(starts.get(), report.paths + report.shrink.paths);
    assert!(report.shrink.attempts <= 100);
    let original = report.first_failure.unwrap();
    let smaller = report.shrunk.unwrap();
    let chosen = |r: &Saved| r.trace().iter().map(|d| d.chosen).collect::<Vec<_>>();
    assert_eq!(original.input(), &u64::MAX);
    assert!(!original.is_shrunk());
    assert_eq!(chosen(&original), [1, 0]);
    assert_eq!(smaller.input(), &1);
    assert!(smaller.is_shrunk());
    assert_eq!(chosen(&smaller), [0, 0]);
    let before = draws.get();
    for record in [original, smaller] {
        assert_eq!(record.seed(), report.seed);
        assert_eq!(record.schedule_seed(), report.seed);
        assert_eq!(*record.kind(), 7);
        let text = record.encode().unwrap();
        let loaded = Saved::decode(&text).unwrap();
        assert_eq!(loaded, record);
        let replayed = loaded.replay("bits-v1", Bits::bad, Bits::snapshot).unwrap();
        assert_eq!(loaded.states().last(), Some(&replayed.snapshot()));
    }
    assert_eq!(draws.get(), before);
}

#[test]
fn a_different_violation_cannot_replace_the_original() {
    let batch = Cases::generate(|g| g.number(50))
        .with(Config {
            cases: 2,
            ..Config::default()
        })
        .prepare();
    let start = |n: &u64| if *n == 0 { Bits::new(n) } else { Bits::bad(n) };
    let report = batch.check("bits", start, Bits::snapshot);
    let original = report.first_failure.unwrap();
    assert_eq!((original.input(), original.schedule_seed()), (&50, 1));
    assert_eq!(report.shrunk.unwrap().input(), &1);

    let tried_other = Cell::new(false);
    let generated = Cases::generate(|g| g.number(50))
        .requires(|&n| n != 0)
        .check(
            "bits",
            |n| {
                if *n == 1 {
                    tried_other.set(true);
                    Bits::bad(&0) // Every path fails with kind 9.
                } else {
                    Bits::bad(n)
                }
            },
            Bits::snapshot,
        );
    assert!(tried_other.get());
    assert_eq!(*generated.first_failure.unwrap().kind(), 7);
    let smaller = generated.shrunk.unwrap();
    assert_eq!((smaller.input(), smaller.kind()), (&2, &7));
}

#[test]
fn shrink_work_cannot_exceed_any_budget() {
    let check = |shrink, max_paths, max_steps| {
        let config = Config {
            cases: 1,
            attempts: 2,
            shrink,
            max_paths,
            max_steps,
            limits: Limits {
                paths: 4,
                samples: 0,
                steps: 2,
            },
            ..Config::default()
        };
        let report = Cases::any::<u64>().requires(|&n| n > 0).with(config).check(
            "bits",
            Bits::bad,
            Bits::snapshot,
        );
        assert_eq!(report.status, Status::Failed);
        assert!(report.paths + report.shrink.paths <= max_paths);
        assert!(report.steps + report.shrink.steps <= max_steps);
        assert!(report.shrink.attempts <= shrink);
        report
    };
    assert_eq!(check(0, 50, 100).shrink, Shrink::default());
    for report in [check(1, 50, 100), check(100, 4, 100), check(100, 50, 8)] {
        assert!(report.shrink.limited);
        assert!(report.shrunk.is_none());
        assert!(report.first_failure.is_some());
    }
}

#[test]
fn strict_replay_checks_identity_input_ready_sets_every_state_and_both_ends() {
    let record = Cases::fixed([10])
        .check("bits", Bits::bad, Bits::snapshot)
        .first_failure
        .unwrap();
    let text = record.encode().unwrap();
    assert!(Saved::decode(&text.replace("bits", "other")).is_err());
    assert!(Saved::decode(&format!("{text} ")).is_err());
    assert!(Saved::decode("cases-v2").is_err());
    assert!(matches!(
        record.replay("other", Bits::bad, Bits::snapshot),
        Err(ReplayError::Model)
    ));
    assert!(matches!(
        record.replay_for("bits", &11, Bits::bad, Bits::snapshot),
        Err(ReplayError::Input)
    ));
    assert!(matches!(
        record.replay("bits", Bits::new, Bits::snapshot),
        Err(ReplayError::Outcome)
    ));
    let replay = |r: &Saved| r.replay("bits", Bits::bad, Bits::snapshot);
    assert_eq!(record.states().len(), record.trace().len() + 2);
    for index in 0..record.states().len() {
        let mut edited = record.clone();
        edited.states[index].0 += 1;
        let loaded = Saved::decode(&edited.encode().unwrap()).unwrap();
        assert!(matches!(replay(&loaded), Err(ReplayError::States)));
    }
    let mismatch = |mut edited: Saved, expected| {
        edited.states.resize(edited.trace.len() + 2, (0, 0, 0));
        assert!(
            matches!(replay(&edited), Err(ReplayError::Schedule(actual)) if actual == expected)
        );
    };
    let mut ready = record.clone();
    ready.trace[0].runnable = vec![1];
    mismatch(ready, Mismatch::RunnableChanged);
    let mut disabled = record.clone();
    disabled.trace[1].chosen = 42;
    assert!(Saved::decode(&disabled.encode().unwrap()).is_err());
    mismatch(disabled, Mismatch::NotRunnable);
    let mut short = record.clone();
    short.trace.pop();
    mismatch(short, Mismatch::Truncated);
    let mut long = record.clone();
    long.trace.push(record.trace[0].clone());
    mismatch(long, Mismatch::Trailing);
    let mut wrong_kind = record.clone();
    wrong_kind.kind = 9;
    assert!(matches!(replay(&wrong_kind), Err(ReplayError::Outcome)));
}

#[test]
fn setup_failure_and_blocking_at_the_start_stay_distinct() {
    struct Setup(u64);
    impl Model for Setup {
        type Id = ();
        type Failure = u8;
        fn prepare(&mut self) -> Result<(), u8> {
            self.0 += 1;
            if self.0 == 1 { Err(5) } else { Ok(()) }
        }
        fn runnable(&self) -> Option<Vec<()>> {
            Some(vec![])
        }
        fn step(&mut self, (): ()) -> Result<(), u8> {
            unreachable!()
        }
    }
    let start = |n: &u64| Setup(*n);
    let failed = Cases::fixed([0]).check("setup", start, |m| m.0);
    assert_eq!(
        (failed.status, failed.paths, failed.steps),
        (Status::Failed, 1, 0)
    );
    let record = failed.first_failure.unwrap();
    assert_eq!(record.states(), &[0, 1]);
    assert!(record.trace().is_empty());
    record.replay("setup", start, |m| m.0).unwrap();
    let blocked = Cases::fixed([1]).check("setup", start, |m| m.0);
    assert_eq!(
        (blocked.status, blocked.paths, blocked.steps),
        (Status::Interrupted, 1, 0)
    );
    let invalid = Cases::fixed([1]).check("", start, |m| m.0);
    assert_eq!((invalid.status, invalid.paths), (Status::Error, 0));
}

#[test]
fn sampled_record_carries_root_schedule_and_actual_path_seeds() {
    let config = Config {
        seed: Seed::Fixed(42),
        limits: Limits {
            paths: 0,
            samples: 16,
            steps: 2,
        },
        ..Config::default()
    };
    let start = |n: &u64| Bits {
        fail: (*n == 9).then_some(3),
        ..Bits::new(n)
    };
    let check = || {
        Cases::fixed([8, 9])
            .with(config)
            .check("bits", start, Bits::snapshot)
    };
    let report = check();
    assert_eq!(report, check());
    assert_eq!((report.status, report.samples), (Status::Failed, 32));
    let original = report.first_failure.unwrap();
    assert_eq!((original.seed(), original.schedule_seed()), (42, 43));
    let mut directly = start(original.input());
    let path = crate::testing::schedule::run(&mut directly, original.path_seed().unwrap(), 2);
    assert_eq!(path.trace, original.trace());
    let loaded = Saved::decode(&original.encode().unwrap()).unwrap();
    loaded.replay("bits", start, Bits::snapshot).unwrap();
}

#[test]
fn a_graph_executor_and_a_rust_model_receive_the_same_inputs_and_budgets() {
    use crate::testing::schedule::{explore_bounded, lean::Graph};
    let batch = Cases::any::<u64>().seed(23).prepare();
    let rust = batch.check(
        "one-bit",
        |n| Bits {
            left: 1,
            ..Bits::new(n)
        },
        Bits::snapshot,
    );
    let mut seen = Vec::new();
    let graphs = batch.run(|plan| {
        seen.push((*plan.input, plan.seed, plan.limits));
        let graph = Graph::from_export(
            b"one bit",
            &plan.input.to_le_bytes(),
            r#"[["0","1"],[["start",false,false,["0","1"],[1,2]],
                ["zero",true,false,[],[null,null]],["one",true,false,[],[null,null]]]]"#,
        )
        .map_err(|e| e.to_string())?;
        let mut steps = 0;
        let search = explore_bounded(
            plan.seed,
            plan.limits,
            || graph.start(),
            |_, path| steps += path.trace.len(),
        );
        Ok(Execution::from_search(search, steps, |path| {
            path.trace
                .iter()
                .map(|d| d.chosen.to_owned())
                .collect::<Vec<_>>()
        }))
    });
    assert!(
        seen.into_iter()
            .eq(batch.plans().map(|p| (*p.input, p.seed, p.limits)))
    );
    assert_eq!(
        (graphs.status, graphs.paths, graphs.steps),
        (Status::Sampled, 64, 64)
    );
    assert_eq!(
        (rust.status, rust.paths, rust.steps),
        (graphs.status, graphs.paths, graphs.steps)
    );
}

#[test]
fn equal_counters_do_not_hide_why_an_order_stopped() {
    struct Job {
        wait: bool,
        steps: usize,
    }
    impl Model for Job {
        type Id = u8;
        type Failure = ();
        fn runnable(&self) -> Option<Vec<u8>> {
            match self.steps {
                0 => Some(vec![1]),
                1 if self.wait => Some(vec![]),
                1 => Some(vec![2]),
                _ => None,
            }
        }
        fn step(&mut self, _: u8) -> Result<(), ()> {
            self.steps += 1;
            Ok(())
        }
    }
    let check = |wait, steps| {
        let limits = Limits {
            paths: 1,
            samples: 0,
            steps,
        };
        Cases::fixed([7])
            .with(Config {
                limits,
                ..Config::default()
            })
            .check("job", |_| Job { wait, steps: 0 }, |m| m.steps)
    };
    let waiting = check(true, 1);
    let overlong = check(false, 1);
    for report in [&waiting, &overlong] {
        assert!(report.interrupted);
        assert_eq!(report.status, Status::Interrupted);
        assert_eq!((report.inputs, report.paths, report.steps), (1, 1, 1));
    }
    assert_ne!(waiting, overlong);
    assert_eq!(waiting.interruption, Some(Interruption::Blocked));
    assert_eq!(overlong.interruption, Some(Interruption::StepLimit));
    let no_steps = check(true, 0);
    assert_eq!(no_steps.interruption, Some(Interruption::Budget));
    assert_eq!(no_steps.paths, 0);
    let done = check(false, 2);
    assert_eq!((done.status, done.interruption), (Status::Passed, None));
    let prefix = Cases::fixed([7])
        .with(Config {
            limits: Limits {
                paths: 1,
                samples: 0,
                steps: 2,
            },
            ..Config::default()
        })
        .check("bits", Bits::new, Bits::snapshot);
    assert_eq!(prefix.interruption, Some(Interruption::PathLimit));
}
