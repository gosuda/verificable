use std::cell::Cell;
use verificable::testing::{
    cases::{self, Cases, Generator},
    search::{Config, Feedback, Mode, Status, run},
};

const CONFIG: Config = Config {
    seed: 42,
    mode: Mode::Targeted,
    cases: 32,
    attempts: 128,
    shrink: 64,
};

#[test]
fn targeted_draws_leave_the_ordinary_seed_stream_intact() {
    let generate = |g: &mut Generator| g.any::<(u64, u64, u64)>();
    let score = |&(a, b, c): &(u64, u64, u64)| {
        Feedback::score(i128::from(a) + i128::from(b) - i128::from(c), ())
    };
    let ordinary = run(
        Config {
            mode: Mode::Ordinary,
            ..CONFIG
        },
        generate,
        |_| true,
        score,
    );
    let batch = Cases::generate(generate)
        .with(cases::Config {
            seed: CONFIG.seed.into(),
            cases: CONFIG.cases,
            attempts: CONFIG.attempts,
            ..Default::default()
        })
        .prepare();
    assert_eq!(ordinary.status, Status::Sampled);
    assert_eq!(ordinary.targeted, 0);
    assert!(batch.inputs().eq(ordinary.samples.iter().map(|s| &s.input)));

    let targeted = run(CONFIG, generate, |_| true, score);
    assert_eq!(targeted.status, Status::Sampled);
    assert_eq!(targeted, run(CONFIG, generate, |_| true, score));
    assert_eq!(targeted.samples[..6], ordinary.samples[..6]);
    assert_eq!(targeted.targeted, (targeted.attempts - 6).div_ceil(2));
    let fresh: Vec<_> = targeted.samples.iter().filter(|s| !s.targeted).collect();
    assert!(fresh.len() > 6 && fresh.len() < CONFIG.cases);
    assert!(ordinary.samples.iter().take(fresh.len()).eq(fresh));
    assert_eq!(targeted.best().unwrap().input, (u64::MAX, u64::MAX, 0));
    assert!(targeted.best().unwrap().targeted);
    assert!(targeted.best().unwrap().feedback.score > ordinary.best().unwrap().feedback.score);
}

#[test]
fn changing_the_score_changes_which_interior_values_are_found() {
    let try_for = |goal, mode| {
        run(
            Config {
                mode,
                cases: 64,
                attempts: 192,
                ..CONFIG
            },
            |g| g.number(1023),
            |_| true,
            |&n| Feedback::score(-i128::from(n.abs_diff(goal)), n),
        )
    };
    for goal in [375, 913] {
        let baseline = try_for(goal, Mode::Ordinary);
        let targeted = try_for(goal, Mode::Targeted);
        assert_eq!(baseline.status, Status::Sampled);
        assert_eq!(targeted.status, Status::Sampled);
        assert!(baseline.best().unwrap().feedback.score < 0);
        let best = targeted.best().unwrap();
        assert_eq!(
            (best.input, best.feedback.score, best.targeted),
            (goal, 0, true)
        );
        assert!(targeted.failure().is_none());
    }
}

#[test]
fn filtering_and_repeated_values_spend_the_same_attempt_budget() {
    let calls = Cell::new(0);
    let report = run(
        CONFIG,
        |g| g.number(63) % 2,
        |&n| n == 1,
        |&n| {
            calls.set(calls.get() + 1);
            assert_eq!(n, 1);
            Feedback::score(i128::MIN, n)
        },
    );
    assert_eq!(report.status, Status::Exhausted);
    assert_eq!(report.attempts, CONFIG.attempts);
    assert!(report.duplicates > 0 && report.rejected > 0 && report.targeted > 0);
    assert_eq!(report.rejected + report.duplicates + 1, report.attempts);
    assert_eq!(report.samples.len(), 1);
    assert_eq!(calls.get(), 2); // Discovery and confirmation only.
    assert_eq!(report.best().unwrap().feedback.score, i128::MIN);

    let filtered = run(
        CONFIG,
        |g| g.number(10),
        |_| false,
        |_| -> Feedback<()> { panic!() },
    );
    assert_eq!(filtered.status, Status::Exhausted);
    assert_eq!(filtered.rejected, CONFIG.attempts);
    assert_eq!(filtered.targeted, 0);
    assert!(filtered.best().is_none());
    let constant = run(CONFIG, |_| (), |_| true, |_| Feedback::score(0, ()));
    assert_eq!(constant.status, Status::Exhausted);
    assert_eq!(constant.duplicates, CONFIG.attempts - 1);
    assert_eq!(constant.targeted, 0);
}

#[test]
fn no_budget_means_no_callbacks_or_pass() {
    for (cases, attempts) in [(0, 10), (10, 0), (0, 0)] {
        let report = run(
            Config {
                cases,
                attempts,
                ..CONFIG
            },
            |_| -> () { panic!() },
            |_| panic!(),
            |_| -> Feedback<()> { panic!() },
        );
        assert_eq!(report.status, Status::Empty);
        assert_eq!(report.attempts, 0);
        assert!(report.best().is_none() && report.failure().is_none());
    }
}

#[test]
fn an_extreme_score_does_not_turn_a_failure_into_a_best_input() {
    let report = run(
        Config {
            cases: 2,
            shrink: 0,
            ..CONFIG
        },
        |g| g.number(10),
        |_| true,
        |&n| Feedback {
            score: if n == 0 { i128::MIN } else { i128::MAX },
            result: n,
            check: if n == 0 { Ok(()) } else { Err("positive") },
        },
    );
    assert_eq!(report.status, Status::Failed);
    assert_eq!(report.samples.len(), 2);
    assert_eq!(report.best().unwrap().input, 0);
    assert_eq!(report.failure().unwrap().input, 10);
    assert_eq!(report.shrink_attempts, 0);
    assert!(report.shrink_limited && report.shrunk.is_none());
}

#[test]
fn reductions_keep_the_guard_and_failure_kind_but_record_their_own_results() {
    let generate = |g: &mut Generator| g.number(100);
    let requires = |&n: &u64| n != 0;
    let evaluate = |&n: &u64| {
        assert!(n > 0);
        Feedback {
            score: i128::from(n),
            result: n * 2,
            check: if n >= 70 {
                Err("overflow")
            } else {
                Err("unrelated")
            },
        }
    };
    let report = run(CONFIG, generate, requires, evaluate);
    assert_eq!(report.status, Status::Failed);
    assert_eq!(report.rejected, 1);
    assert_eq!(report.samples.len(), 1);
    assert!(report.best().is_none());
    let first = report.failure().unwrap();
    let reduced = report.shrunk.as_ref().unwrap();
    assert_eq!(
        (first.input, first.feedback.score, first.feedback.result),
        (100, 100, 200)
    );
    assert_eq!(
        (
            reduced.input,
            reduced.feedback.score,
            reduced.feedback.result
        ),
        (70, 70, 140)
    );
    assert_eq!(reduced.feedback.check, Err("overflow"));
    assert!(report.shrink_attempts <= CONFIG.shrink && !report.shrink_limited);
    first.replay(generate, requires, evaluate).unwrap();
    reduced.replay(generate, requires, evaluate).unwrap();
}
