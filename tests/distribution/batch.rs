include!("../../examples/distribution.rs");

use verificable::testing::{
    cases::{Config, Status as RunStatus, requires},
    distribution::{Diagnostic, Status},
    schedule::Limits,
};

#[test]
fn refund_example_and_a_counterexample_to_a_stronger_path_requirement() {
    main().unwrap();
    let batch = Cases::fixed([0, 100, 200]).seed(42).prepare();
    let rules = [Requirement::path("retry", 2).fraction(1, 2)];
    let report = measure(&batch, &rules).unwrap();
    assert_eq!(report.status, Status::Unmet);
    assert!(report.complete);
    assert_eq!(report.mode, Mode::Observed);
    let count = |name| {
        report
            .labels
            .iter()
            .find(|r| r.label == name)
            .unwrap()
            .count
    };
    assert_eq!(count("eligible"), 2);
    assert_eq!(count("condition_unreached"), 1);
    assert_eq!(count("lost_after_commit"), 2);
    assert_eq!(count("retry"), 2);
    assert!(report.labels.iter().all(|r| r.lower_bound.is_none()));
    let mut lost = Refund::new(100);
    let mut trace = None;
    let search = schedule::explore_with(
        || Refund::new(100),
        |model, path| {
            if model.lost {
                trace = Some(path.trace.clone());
            }
        },
    );
    assert_eq!(search.paths, 2);
    let run = schedule::replay(&mut lost, &trace.unwrap());
    assert_eq!(run.outcome, Outcome::Complete);
    assert!(lost.retried);
    assert_eq!(lost.paid, 100);
    assert_eq!(
        lost.labels().collect::<Vec<_>>(),
        ["lost_after_commit", "retry"]
    );
}

#[test]
fn boundary_guided_and_fixed_batches_are_all_descriptive() {
    let generated = Cases::any::<u64>().seed(37).prepare();
    let rules = [Requirement::input("zero", 1).fraction(1, 32)];
    let classify_zero = |&x: &u64| (x == 0).then_some("zero");
    let report = classify(&generated, &rules, classify_zero).unwrap();
    assert!(report.passed());
    assert_eq!(report.labels[0].count, 1);
    assert_eq!(report.mode, Mode::Observed);
    assert_eq!(report.confidence, None);
    let repeated = Cases::any::<u64>().seed(generated.seed).prepare();
    assert_eq!(report, classify(&repeated, &rules, classify_zero).unwrap());

    let guided = requires!(|x: u64| x < 100 && x > 0).seed(8).prepare();
    assert!(guided.probes > 0);
    let report = classify(
        &guided,
        &[Requirement::input("inside", 32).fraction(1, 1)],
        |&x| (x > 0 && x < 100).then_some("inside"),
    )
    .unwrap();
    assert!(report.passed());
    assert_eq!(report.attempts, guided.attempts as u64);
    assert_eq!(report.mode, Mode::Observed);
    assert_eq!(report.confidence, None);

    let fixed = Cases::fixed([0, 0, 1, 0]).prepare();
    let report = classify(&fixed, &rules, classify_zero).unwrap();
    assert_eq!((report.inputs, report.labels[0].count), (4, 3));
    assert_eq!(report.mode, Mode::Observed);
    assert_eq!(report.duplicates, 0);
    assert_eq!(report.confidence, None);
}

#[test]
fn round_robin_and_repeated_seeded_paths_are_observations_without_bounds() {
    let batch = Cases::fixed([100])
        .with(Config {
            limits: Limits {
                paths: 0,
                samples: 12,
                steps: 3,
            },
            ..Config::default()
        })
        .seed(123)
        .prepare();
    let rules = [Requirement::path("retry", 1).fraction(1, 12)];
    let report = measure(&batch, &rules).unwrap();
    assert!(report.passed());
    assert_eq!((report.inputs, report.paths), (1, 12));
    assert_eq!(report.mode, Mode::Observed);
    assert!(report.confidence.is_none());
    assert!(report.labels.iter().all(|r| r.lower_bound.is_none()));
    assert_eq!(report.json(), measure(&batch, &rules).unwrap().json());
}

#[test]
fn a_successful_prefix_cannot_hide_exhaustion_or_a_precondition_panic() {
    let config = Config {
        cases: 2,
        attempts: 5,
        ..Config::default()
    };
    let duplicate = Cases::generate(|_| 1).with(config).prepare();
    let rule = [Requirement::input("eligible", 1)];
    let report = classify(&duplicate, &rule, input_labels).unwrap();
    assert_eq!(report.status, Status::Insufficient);
    assert!(!report.complete && !report.passed());
    assert_eq!((report.inputs, report.duplicates), (1, 4));
    assert_eq!(report.diagnostics, [Diagnostic::HighDuplication]);
    assert_eq!(
        measure(&duplicate, &rule).unwrap().status,
        Status::Insufficient
    );

    let filtered = Cases::fixed([1, 2, 3]).requires(|_| false).prepare();
    let report = classify(&filtered, &rule, input_labels).unwrap();
    assert_eq!(report.inputs, 0);
    assert_eq!(report.diagnostics, [Diagnostic::HighFiltering]);
    assert!(!report.passed());

    let broken = Cases::fixed([1, 2])
        .requires(|&x| {
            assert_eq!(x, 1);
            true
        })
        .prepare();
    let report = classify(&broken, &rule, input_labels).unwrap();
    assert_eq!(report.status, Status::Incomplete);
    assert!(!report.complete && !report.passed());
}

#[test]
fn a_step_limit_or_mismatched_search_counts_cannot_go_unnoticed() {
    let batch = Cases::fixed([0, 10])
        .with(Config {
            limits: Limits {
                paths: 2,
                samples: 0,
                steps: 1,
            },
            ..Config::default()
        })
        .prepare();
    let report = measure(&batch, &[Requirement::path("condition_unreached", 1)]).unwrap();
    assert_eq!(report.status, Status::Incomplete);
    // Only the first input finished a path.
    assert_eq!((report.inputs, report.paths), (2, 1));
    assert!(!report.passed());

    let batch = Cases::fixed([100]).prepare();
    let run = batch.check("refund", |&n| Refund::new(n), Refund::clone);
    assert_eq!(run.status, RunStatus::Passed);
    let mut counts = Distribution::new(Mode::Observed, &[]).unwrap();
    counts.observe(Unit::Input, Phase::Explore, ["eligible"]);
    counts.observe(Unit::Path, Phase::Explore, ["retry"]);
    assert!(matches!(
        counts.finish_search(&run),
        Err(Error::InconsistentTotals)
    ));
    for mode in [
        Mode::Exhaustive,
        Mode::Iid {
            unit: Unit::Path,
            samples: 2,
        },
    ] {
        let d = Distribution::new(mode, &[]).unwrap();
        assert!(matches!(d.finish_search(&run), Err(Error::BatchMode)));
    }
}

// A store that forgets the receipt before the second save pays twice.
struct Broken(Refund);

impl Model for Broken {
    type Id = Step;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<Step>> {
        self.0.runnable()
    }

    fn step(&mut self, step: Step) -> Result<(), Self::Failure> {
        if step == Step::Retry {
            self.0.receipt = None;
        }
        self.0.step(step)
    }
}

#[test]
fn an_actual_shrink_and_replay_are_excluded_from_the_failed_search() {
    let batch = Cases::any::<u32>().seed(42).prepare();
    let start = |&n: &u32| Broken(Refund::new(n));
    let observe = |m: &Broken| m.0.clone();
    let mut counts = Distribution::new(Mode::Observed, &[Requirement::path("retry", 1)]).unwrap();
    let run = batch.run(|plan| {
        counts.observe(Unit::Input, Phase::Explore, input_labels(plan.input));
        let mut steps = 0;
        let search = schedule::explore_bounded(
            plan.seed,
            plan.limits,
            || start(plan.input),
            |model, path| {
                steps += path.trace.len();
                counts.observe(Unit::Path, Phase::Explore, model.0.labels());
            },
        );
        Ok(Execution::from_search(search, steps, |path| path))
    });
    assert_eq!(run.status, RunStatus::Failed);
    // The built-in shrinker runs separately. Its extra work cannot change
    // the observations of the original search.
    let reduced = batch.check("broken", start, observe);
    let first = reduced.first_failure.as_ref().unwrap();
    assert_eq!(first.trace(), run.first_failure.as_ref().unwrap().trace);
    let smaller = reduced.shrunk.as_ref().unwrap();
    assert_eq!(*first.input(), u32::MAX);
    assert_eq!(*smaller.input(), 1);
    assert!(reduced.shrink.paths > 0);
    let retry = smaller.replay("broken", start, observe).unwrap().0;
    assert_eq!(retry.paid, 2);
    counts.observe(
        Unit::Path,
        Phase::Shrink,
        smaller.states().last().unwrap().labels(),
    );
    counts.observe(Unit::Path, Phase::Replay, retry.labels());
    let report = counts.finish_search(&run).unwrap();
    assert_eq!(report.status, Status::Incomplete);
    assert_eq!((report.inputs, report.paths), (2, 3));
    assert_eq!(
        report
            .labels
            .iter()
            .find(|r| r.label == "retry")
            .unwrap()
            .count,
        1
    );
    assert!(!report.passed());
}
