use std::cell::Cell;
use verificable::testing::{
    cases::Generator,
    search::{Config, Feedback, Mode, Phase, ReplayError, Sample, Status, run},
};

const CONFIG: Config = Config {
    seed: u64::MAX,
    mode: Mode::Targeted,
    cases: 12,
    attempts: 96,
    shrink: 32,
};

fn generate(g: &mut Generator) -> u64 {
    g.number(100)
}

fn evaluate(&n: &u64) -> Feedback<u64, u8> {
    Feedback {
        score: i128::from(n),
        result: n / 2,
        check: if n > 90 { Err(1) } else { Ok(()) },
    }
}

#[test]
fn replay_checks_input_and_admission_before_checking_observations() {
    let report = run(CONFIG, generate, |_| true, evaluate);
    let json = serde_json::to_string(report.failure().unwrap()).unwrap();
    let saved: Sample<u64, u64, u8> = serde_json::from_str(&json).unwrap();
    assert_eq!(saved.choices(), "v1-64");
    saved.replay(generate, |_| true, evaluate).unwrap();
    assert_eq!(
        saved.replay(|g| generate(g) + 1, |_| panic!(), |_| panic!()),
        Err(ReplayError::Input)
    );
    assert_eq!(
        saved.replay(generate, |_| false, |_| panic!()),
        Err(ReplayError::Admission)
    );
    for check in [Ok(()), Err(2)] {
        assert_eq!(
            saved.replay(
                generate,
                |_| true,
                |n| Feedback {
                    check,
                    ..evaluate(n)
                }
            ),
            Err(ReplayError::Failure)
        );
    }
    assert_eq!(
        saved.replay(
            generate,
            |_| true,
            |n| Feedback {
                score: 99,
                ..evaluate(n)
            }
        ),
        Err(ReplayError::Score)
    );
    assert_eq!(
        saved.replay(
            generate,
            |_| true,
            |n| Feedback {
                result: 51,
                ..evaluate(n)
            }
        ),
        Err(ReplayError::Result)
    );
    let passing = report.best().unwrap();
    assert_eq!(
        passing.replay(
            generate,
            |_| true,
            |n| Feedback {
                check: Err(1),
                ..evaluate(n)
            }
        ),
        Err(ReplayError::Failure)
    );
}

#[test]
fn a_single_lucky_match_does_not_confirm_a_flaky_replay() {
    let report = run(CONFIG, generate, |_| true, evaluate);
    let saved = report.failure().unwrap();
    let seen = Cell::new(false);
    let replay = saved.replay(
        generate,
        |_| true,
        |n| {
            let mut feedback = evaluate(n);
            if seen.replace(true) {
                feedback.score += 1;
            }
            feedback
        },
    );
    assert_eq!(replay, Err(ReplayError::Score));
}

#[test]
fn recordings_reject_missing_trailing_clamped_and_noncanonical_words() {
    type Saved = Sample<u64, u64, u8>;
    let report = run(CONFIG, generate, |_| true, evaluate);
    let json = serde_json::to_string(report.failure().unwrap()).unwrap();
    for token in ["v1-", "v1-6400", "v1-ff01"] {
        let saved: Saved = serde_json::from_str(&json.replace("v1-64", token)).unwrap();
        assert_eq!(
            saved.replay(generate, |_| panic!(), |_| panic!()),
            Err(ReplayError::Choices)
        );
    }
    for token in ["v2-64", "v1-zz", "v1-80", "v1-e400"] {
        assert!(serde_json::from_str::<Saved>(&json.replace("v1-64", token)).is_err());
    }
}

#[test]
fn unit_failures_and_full_width_values_survive_json() {
    let observe = |_: &u64| Feedback {
        score: i128::MIN,
        result: u128::MAX,
        check: Err(()),
    };
    let report = run(CONFIG, generate, |_| true, observe);
    let json = serde_json::to_string(report.failure().unwrap()).unwrap();
    let saved: Sample<u64, u128> = serde_json::from_str(&json).unwrap();
    assert_eq!(saved.feedback.check, Err(()));
    saved.replay(generate, |_| true, observe).unwrap();
}

#[test]
fn changes_in_length_record_the_actual_tape_including_zero_filled_words() {
    let generate = |g: &mut Generator| {
        let n = g.number(12);
        (0..n).map(|_| g.number(n)).collect::<Vec<_>>()
    };
    let score = |xs: &Vec<u64>| Feedback::score(-(xs.len() as i128), xs.len());
    let report = run(CONFIG, generate, |_| true, score);
    assert_eq!(report.status, Status::Sampled);
    assert!(report.samples.iter().any(|s| s.choices() == "v1-_0cx13_"));
    assert!(
        report
            .samples
            .iter()
            .any(|s| s.targeted && s.choices() == "v1-0100")
    );
    for sample in report.samples {
        let json = serde_json::to_string(&sample).unwrap();
        let saved: Sample<Vec<u64>, usize> = serde_json::from_str(&json).unwrap();
        saved.replay(generate, |_| true, score).unwrap();
    }
}

#[test]
fn unstable_generation_filtering_and_feedback_never_count_as_samples() {
    let flip = Cell::new(false);
    let toggle = || flip.replace(!flip.get());
    let input = run(CONFIG, |_| u64::from(toggle()), |_| true, evaluate);
    assert_eq!(input.status, Status::Unstable(ReplayError::Input));
    let tape = run(
        CONFIG,
        |g| {
            if toggle() {
                g.number(0);
            }
            0
        },
        |_| true,
        evaluate,
    );
    assert_eq!(tape.status, Status::Unstable(ReplayError::Choices));
    let guard = run(CONFIG, generate, |_| toggle(), evaluate);
    assert_eq!(guard.status, Status::Unstable(ReplayError::Admission));

    for mismatch in [
        ReplayError::Result,
        ReplayError::Score,
        ReplayError::Failure,
    ] {
        let report = run(
            CONFIG,
            generate,
            |_| true,
            |_| {
                let mut feedback = evaluate(&100);
                if toggle() {
                    match mismatch {
                        ReplayError::Result => feedback.result += 1,
                        ReplayError::Score => feedback.score += 1,
                        _ => feedback.check = Err(2),
                    }
                }
                feedback
            },
        );
        assert_eq!(report.status, Status::Unstable(mismatch));
        assert!(report.samples.is_empty());
        assert!(report.failure().is_none());
        assert_eq!(report.shrink_attempts, 0);
    }
}

#[test]
fn unstable_shrinking_keeps_the_original_counterexample() {
    let flip = Cell::new(false);
    let report = run(
        CONFIG,
        generate,
        |&n| n > 0,
        |&n| {
            let changed = n == 50 && flip.replace(true);
            Feedback {
                score: i128::from(n) + i128::from(changed),
                result: n,
                check: Err("broken"),
            }
        },
    );
    assert_eq!(report.status, Status::Unstable(ReplayError::Score));
    assert_eq!(report.failure().unwrap().input, 100);
    assert!(report.shrunk.is_none());
    assert!(report.shrink_attempts <= CONFIG.shrink);
}

#[test]
fn callback_panics_are_inconclusive() {
    let draw = run(CONFIG, |_| panic!(), |_| true, evaluate);
    assert_eq!(draw.status, Status::Panicked(Phase::Generate));
    let guard = run(CONFIG, generate, |_| panic!(), evaluate);
    assert_eq!(guard.status, Status::Panicked(Phase::Requires));
    let observed = run(CONFIG, generate, |_| true, |_| -> Feedback<()> { panic!() });
    assert_eq!(observed.status, Status::Panicked(Phase::Evaluate));
}
