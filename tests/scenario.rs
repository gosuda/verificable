use std::cell::Cell;
use verificable::testing::scenario::{Error, Outcome, Step, Stop, minimize};

#[path = "scenario/refund.rs"]
mod refund;
#[path = "scenario/store.rs"]
mod store;

fn ids<T>(input: &[Step<T>]) -> Vec<usize> {
    input.iter().map(|step| step.id).collect()
}

type Trial = Outcome<&'static str, Vec<usize>>;

fn failed(input: &[Step<()>]) -> Trial {
    Outcome::Failed {
        kind: "target",
        recording: ids(input),
    }
}

fn replay(_: (), input: &[Step<()>], saved: &Vec<usize>) -> Result<&'static str, String> {
    assert_eq!(&ids(input), saved);
    Ok("target")
}

#[test]
fn removes_a_group_even_when_neither_member_can_be_removed_alone() {
    let input = Step::numbered([(); 4]);
    let evaluate = |(), steps: &[Step<()>]| match ids(steps).as_slice() {
        [0, 1, 2, 3] | [2, 3] => failed(steps),
        _ => Outcome::Passed,
    };
    let result = minimize(&input, "target", 10, || (), evaluate, replay).unwrap();
    assert_eq!(result.stop, Stop::LocalMinimum);
    assert_eq!((result.original_len, result.reduced_len()), (4, 2));
    assert_eq!(ids(&result.reduced), [2, 3]);
    assert_eq!(result.recording, [2, 3]);
    assert_eq!((result.attempts, result.accepted, result.passed), (3, 1, 2));
    assert_eq!(result.replays, 2);
    assert_eq!(ids(&input), [0, 1, 2, 3]);
}

#[test]
fn every_failure_pattern_on_three_steps_reaches_a_single_deletion_minimum() {
    let input = Step::numbered([(); 3]);
    // One bit per subsequence. Bit seven means the original fails.
    for pattern in 128u8..=255 {
        let fails = |steps: &[Step<()>]| {
            let mask = steps.iter().fold(0usize, |set, step| set | (1 << step.id));
            pattern & (1 << mask) != 0
        };
        let result = minimize(
            &input,
            "target",
            30,
            || (),
            |(), steps| {
                if fails(steps) {
                    failed(steps)
                } else {
                    Outcome::Passed
                }
            },
            replay,
        )
        .unwrap();
        assert_eq!(result.stop, Stop::LocalMinimum);
        assert!(fails(&result.reduced));
        for index in 0..result.reduced_len() {
            let mut candidate = result.reduced.clone();
            candidate.remove(index);
            assert!(!fails(&candidate), "pattern {pattern:#010b}");
        }
    }
}

#[test]
fn deleting_a_prerequisite_also_deletes_transitive_dependents() {
    let input = [
        Step::new(41, ()),
        Step::new(9, ()),
        Step::new(5, ()).requires(41),
        Step::new(8, ()),
        Step::new(3, ()).requires(5).requires(9),
    ];
    let evaluate = |(), steps: &[Step<()>]| {
        for (index, step) in steps.iter().enumerate() {
            for required in &step.requires {
                assert!(ids(&steps[..index]).contains(required));
            }
        }
        match ids(steps).as_slice() {
            [41, 9, 5, 8, 3] | [9, 8] => failed(steps),
            _ => Outcome::Rejected,
        }
    };
    let found = minimize(&input, "target", 50, || (), evaluate, replay).unwrap();
    assert_eq!(found.stop, Stop::LocalMinimum);
    assert_eq!(found.recording, [9, 8]);
    assert_eq!(found.accepted, 1);
    assert_eq!(found.rejected, found.attempts - 1);
}

#[test]
fn rejects_bad_identities_before_running_anything() {
    let check = |input: &[Step<()>]| {
        minimize(
            input,
            "target",
            1,
            || panic!("invalid input"),
            |(), s| failed(s),
            replay,
        )
        .unwrap_err()
    };
    let step = || Step::new(1, ());
    assert_eq!(check(&[step(), step()]), Error::DuplicateId(1));
    for prerequisite in [1, 2, 3] {
        assert_eq!(
            check(&[step().requires(prerequisite), Step::new(2, ())]),
            Error::MissingPrerequisite {
                id: 1,
                prerequisite
            },
        );
    }
}

#[test]
fn the_original_must_expose_the_requested_failure_and_replay() {
    let input = Step::numbered([()]);
    let check = |result: Trial| {
        minimize(&input, "target", 8, || (), |(), _| result.clone(), replay).unwrap_err()
    };
    assert_eq!(check(Outcome::Passed), Error::Passed);
    assert_eq!(check(Outcome::Rejected), Error::Rejected);
    assert_eq!(
        check(Outcome::Incomplete("blocked".into())),
        Error::Incomplete("blocked".into())
    );
    assert_eq!(
        check(Outcome::Failed {
            kind: "other",
            recording: vec![0]
        }),
        Error::DifferentFailure("other")
    );
    let err = minimize(
        &input,
        "target",
        8,
        || (),
        |(), steps| failed(steps),
        |(), _, _| Err("trace changed".into()),
    )
    .unwrap_err();
    assert_eq!(err, Error::ReplayFailed("trace changed".into()));
}

#[test]
fn a_failure_during_setup_needs_no_deletions() {
    let result = minimize(&[], "target", 0, || (), |(), input| failed(input), replay).unwrap();
    assert_eq!(result.stop, Stop::LocalMinimum);
    assert_eq!((result.attempts, result.replays), (0, 1));
    assert!(result.reduced.is_empty());
}

#[test]
fn competing_failures_and_rejections_do_not_replace_the_target() {
    let input = Step::numbered([(); 3]);
    let result = minimize(
        &input,
        "target",
        30,
        || (),
        |(), steps| match ids(steps).as_slice() {
            [0, 1, 2] | [0, 2] => failed(steps),
            [2] => Outcome::Rejected,
            [0] => Outcome::Failed {
                kind: "competitor",
                recording: ids(steps),
            },
            _ => Outcome::Passed,
        },
        replay,
    )
    .unwrap();
    assert_eq!(result.stop, Stop::LocalMinimum);
    assert_eq!(result.recording, [0, 2]);
    assert!(result.rejected > 0 && result.other_failures > 0 && result.passed > 0);
    assert_eq!(
        result.attempts,
        result.accepted + result.rejected + result.passed + result.other_failures
    );
    assert_eq!(result.replays, result.accepted + 1);
}

#[test]
fn fresh_state_and_a_hard_attempt_bound_cover_zero_and_partial_reductions() {
    let input = Step::numbered([(); 4]);
    for limit in [0, 1, 2, 3, usize::MAX] {
        let starts = Cell::new(0);
        let result = minimize(
            &input,
            "target",
            limit,
            || {
                starts.set(starts.get() + 1);
                Vec::<usize>::new()
            },
            |mut state, steps| {
                assert!(state.is_empty());
                state.extend(ids(steps));
                Outcome::Failed {
                    kind: "target",
                    recording: state,
                }
            },
            |state, steps, saved| {
                assert!(state.is_empty());
                replay((), steps, saved)
            },
        )
        .unwrap();
        assert_eq!(result.attempts, limit.min(3));
        assert_eq!(starts.get(), 1 + result.attempts + result.replays);
        assert_eq!(result.replays, 1 + result.attempts);
        assert_eq!(result.reduced_len(), [4, 2, 1, 0][result.attempts]);
        if limit < 3 {
            assert_eq!(result.stop, Stop::AttemptLimit);
        } else {
            assert_eq!(result.stop, Stop::LocalMinimum);
        }
    }
}

#[test]
fn incomplete_work_and_replay_drift_leave_the_last_confirmed_recording() {
    let input = Step::numbered([(); 4]);
    for incomplete in [false, true] {
        let result = minimize(
            &input,
            "target",
            30,
            || (),
            |(), steps| {
                if incomplete && steps.len() == 1 {
                    Outcome::Incomplete("step limit".into())
                } else {
                    failed(steps)
                }
            },
            |(), steps, saved| {
                if steps.len() == 1 {
                    Ok("different on replay")
                } else {
                    replay((), steps, saved)
                }
            },
        )
        .unwrap();
        if incomplete {
            assert_eq!(result.stop, Stop::Incomplete("step limit".into()));
            assert_eq!(result.replays, 2);
        } else {
            assert!(matches!(result.stop, Stop::ReplayFailed(_)));
            assert_eq!(result.replays, 3);
        }
        assert_eq!((result.attempts, result.accepted), (2, 1));
        assert_eq!(result.recording, [2, 3]);
        assert_eq!(replay((), &result.reduced, &result.recording), Ok("target"));
    }
}
