use super::*;
use schedule::Limits;

fn plan(initial: u64, a: u64, b: u64) -> Plan {
    Plan {
        input: Input {
            initial,
            amounts: vec![a, b],
        },
        seed: 6,
        limits: Limits::default(),
    }
}

#[test]
fn one_batch_runs_a_thousand_distinct_inputs_without_rewriting_the_subject() {
    let mut program = compile(CAS).unwrap();
    let subject = program.workspace.dir().join("subject.rs");
    let before = fs::read(&subject).unwrap();
    let plans = (1..=1000).map(|n| plan(n + 1, n, 1)).collect::<Vec<_>>();
    let reports = program.explore_batch(&plans).unwrap();
    assert_eq!(reports.len(), plans.len());
    for (plan, result) in plans.iter().zip(reports) {
        assert_eq!(&result.plan, plan);
        assert!(result.exhaustive() && result.paths == 6);
        for path in result.executions {
            assert_eq!(path.states[0].value, plan.input.initial);
            let last = path.states.last().unwrap();
            assert_eq!(last.returns, [Some(true); 2]);
            assert_eq!(last.value, 0);
        }
    }
    assert_eq!(fs::read(subject).unwrap(), before);
}

#[test]
fn one_binary_uses_each_input_and_replays_every_observation() {
    let mut program = compile(STORE).unwrap();
    let original = plan(10_000, 7_000, 7_000);
    assert_eq!(program.original_input(), &original.input);
    let changed = plan(27, 5, 9);
    let plans = [
        original.clone(),
        changed.clone(),
        plan(0, 1, 0),
        plan(u64::MAX, u64::MAX, u64::MAX),
    ];
    let reports = program.explore_batch(&plans).unwrap();
    assert_eq!(reports.len(), plans.len());
    for (report, plan) in reports.iter().zip(&plans) {
        assert_eq!(report.plan, *plan);
        assert!(report.exhaustive());
        for execution in &report.executions {
            assert_eq!(execution.states[0].value, plan.input.initial);
            assert_eq!(execution.states.len(), execution.run.trace.len() + 1);
            assert_eq!(execution.run.outcome, Outcome::Complete);
        }
    }
    assert_eq!(reports[0].paths, 6);
    let first = &reports[0].executions[1];
    assert_eq!(first.run.trace, program.run(6).unwrap().run.trace);
    assert_eq!(
        first.states.iter().map(|s| s.value).collect::<Vec<_>>(),
        [10_000, 10_000, 10_000, 3_000, 3_000]
    );
    assert_eq!(first.states[3].returns, [Some(true), None]);
    assert_eq!(first.states[4].returns, [Some(true); 2]);
    assert_eq!(
        &program
            .replay_input(&original.input, &first.run.trace)
            .unwrap(),
        first
    );
    let raw = program
        .replay_input(&changed.input, &first.run.trace)
        .unwrap();
    assert_eq!(raw, reports[1].executions[1]);
    assert_eq!(raw.states[3].value, 22);
    assert_eq!(raw.states[4].value, 18);
    assert_eq!(reports[1].executions[0].states.last().unwrap().value, 13);
    assert_eq!(
        reports[2].executions[0].states.last().unwrap().returns,
        [Some(false), Some(true)]
    );
    assert_eq!(reports[3].executions[1].states.last().unwrap().value, 0);
    assert_eq!(program.run(6).unwrap().value, 3_000);
}

#[test]
fn budgets_are_per_input_and_distinguish_sampling_from_a_stopped_path() {
    let mut program = compile(CAS).unwrap();
    let mut sampled = plan(10_000, 7_000, 3_000);
    sampled.limits = Limits {
        paths: 1,
        samples: 4,
        steps: 6,
    };
    let mut stopped = sampled.clone();
    stopped.limits.steps = 1;
    let mut skipped = sampled.clone();
    skipped.limits = Limits {
        paths: 0,
        samples: 0,
        steps: 0,
    };
    let mut capped = sampled.clone();
    capped.limits.samples = 0;
    let plans = [
        sampled,
        stopped,
        skipped,
        capped,
        plan(10_000, 7_000, 3_000),
    ];
    let reports = program.explore_batch(&plans).unwrap();
    assert_eq!(program.explore_batch(&plans).unwrap(), reports);
    assert!(reports[..4].iter().all(|r| !r.exhaustive()));
    let sampled = &reports[0];
    assert_eq!((sampled.paths, sampled.samples), (5, 4));
    assert!(sampled.truncated && sampled.interrupted().is_none());
    for path in &sampled.executions[3..] {
        let seed = path.run.seed.unwrap();
        assert_eq!(
            program.run_input(&sampled.plan.input, seed, 6).unwrap(),
            *path
        );
    }
    assert_eq!(reports[1].paths, 0);
    assert_eq!(
        reports[1].interrupted().unwrap().run.outcome,
        Outcome::StepLimit
    );
    assert!(reports[2].executions.is_empty() && reports[2].truncated);
    assert_eq!((reports[3].paths, reports[3].samples), (1, 0));
    assert!(reports[4].exhaustive());
    assert_eq!(reports[4].paths, 6);
    assert!(
        reports[4]
            .executions
            .iter()
            .all(|e| e.states.last().unwrap().value == 0)
    );
}

#[test]
fn invalid_batches_are_refused_and_a_panicking_input_does_not_poison_the_next() {
    let mut program = single_call("let v = 1 / (n - 2); v == a.load(SeqCst)");
    let bad = plan(10, 2, 3);
    assert!(matches!(
        program.explore_batch(&[bad]),
        Err(Error::Input(_))
    ));
    let mut good = plan(10, 2, 3);
    good.input.amounts.pop();
    assert!(matches!(
        program.explore_batch(&vec![good.clone(); 1025]),
        Err(Error::Input(_))
    ));
    assert!(matches!(
        program.run_input(&good.input, 0, 257),
        Err(Error::Input(_))
    ));
    assert!(program.explore_batch(&[]).unwrap().is_empty());
    let mut next = good.clone();
    next.input.amounts[0] = 3;
    let results = program.explore_batch(&[good, next]).unwrap();
    let panic = &results[0].executions[0];
    assert_eq!(panic.run.outcome, Outcome::Failed(()));
    assert!(panic.run.trace.is_empty());
    assert_eq!(panic.states[0].returns, [None]);
    assert_eq!(results[1].executions[0].run.outcome, Outcome::Complete);
}
