use super::*;
use crate::testing::cases::{Cases, Config};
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
fn conserving_money_can_hide_a_wrong_rejection_after_a_stale_cas() {
    let broken = CAS.replace("return true;", "return true; } else { return false;");
    let one = broken.replacen("group.spawn(|| withdraw(&available, 7_000));", "", 1);
    assert_eq!(compile(&one).unwrap().run(6).unwrap().returns, [Some(true)]);
    let mut reject = compile(&broken).unwrap();
    let fixed = reject.explore().unwrap();
    assert!(fixed.exhaustive && fixed.paths == 6);
    for end in fixed.examples {
        assert_eq!(end.value, 3_000);
        assert!(end.returns.contains(&Some(true)) && end.returns.contains(&Some(false)));
    }

    // Two positive requests spend exactly the available funds. Check both
    // approvals independently of conservation and of the Lean oracle.
    let inputs = Cases::generate(|g| {
        let funds = 2 + g.number(9_998);
        let a = 1 + g.number(funds - 2);
        (funds, a, funds - a)
    })
    .with(Config {
        cases: 8,
        ..Config::default()
    })
    .prepare();
    assert!(!inputs.exhausted);
    let plans: Vec<_> = inputs
        .plans()
        .map(|p| {
            let &(funds, a, b) = p.input;
            Plan {
                seed: p.seed,
                limits: p.limits,
                ..plan(funds, a, b)
            }
        })
        .collect();
    assert_eq!(plans.len(), 8);
    let healthy = compile(CAS).unwrap().explore_batch(&plans).unwrap();
    let faulty = reject.explore_batch(&plans).unwrap();
    for (good, bad) in healthy.iter().zip(&faulty) {
        assert!(good.exhaustive() && bad.exhaustive());
        assert_eq!((good.paths, bad.paths), (6, 6));
        for run in &good.executions {
            let end = run.states.last().unwrap();
            assert_eq!(end.returns, [Some(true); 2]);
            assert_eq!(end.value, 0);
        }
        let mut denied = 0;
        for run in &bad.executions {
            let end = run.states.last().unwrap();
            let paid: u64 = bad
                .plan
                .input
                .amounts
                .iter()
                .zip(&end.returns)
                .filter_map(|(&amount, &ok)| (ok == Some(true)).then_some(amount))
                .sum();
            assert_eq!(end.value + paid, bad.plan.input.initial);
            let race = run.run.trace[0].chosen.thread != run.run.trace[1].chosen.thread;
            assert_eq!(end.returns.contains(&Some(false)), race);
            denied += usize::from(race);
        }
        assert_eq!(denied, 4);
    }
    let first = &faulty[0];
    assert_eq!(first.plan.input, plan(2, 1, 1).input);
    let race = &first.executions[1];
    use Operation::{CompareExchange, Load};
    assert_eq!(
        race.run
            .trace
            .iter()
            .map(|d| (d.chosen.thread, reject.sites[d.chosen.site].operation))
            .collect::<Vec<_>>(),
        [
            (0, Load),
            (1, Load),
            (0, CompareExchange),
            (1, CompareExchange)
        ]
    );
    assert_eq!(race.states[4].returns, [Some(true), Some(false)]);
    assert_eq!(race.states[4].value, 1);
    assert_eq!(
        reject
            .replay_input(&first.plan.input, &race.run.trace)
            .unwrap(),
        *race
    );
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
