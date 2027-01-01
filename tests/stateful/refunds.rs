include!("../../examples/stateful_refunds.rs");

use verificable::testing::{
    scenario::{self, Step},
    schedule::{Decision, Mismatch},
    stateful::{Command, RunOf, StepOf, ValueError},
};

fn command(id: usize, rule: Rule, input: usize) -> StepOf<Refunds> {
    let step = Step::new(id, Command { rule, input });
    if rule == Pay {
        step
    } else {
        step.requires(input)
    }
}

fn original() -> RunOf<Refunds> {
    stateful::run(1, Limits::default(), Refunds::default()).unwrap()
}

#[test]
fn packaged_refund_example_runs() {
    main().unwrap();
}

#[test]
fn fixed_seed_reduces_both_commands_and_the_schedule_of_a_surviving_restart() {
    let first = original();
    assert_eq!(first.seed, Some(1));
    assert_eq!(first.status, Status::Failed("duplicate payout"));
    assert_eq!((first.commands.len(), first.decisions()), (27, 7));
    assert_eq!(first.observations.len(), 1 + 27 + 7);
    assert_eq!(first, original());
    let report = stateful::minimize(&first, 200, Refunds::default).unwrap();
    assert_eq!(
        report,
        stateful::minimize(&original(), 200, Refunds::default).unwrap()
    );
    assert_eq!(report.stop, Stop::LocalMinimum);
    assert_eq!(
        (report.attempts, report.accepted, report.replays),
        (26, 4, 6)
    );
    assert_eq!((report.original_len, report.reduced_len()), (34, 6));
    let reduced = &report.recording;
    assert_eq!(reduced.status, first.status);
    assert_eq!(
        reduced.commands,
        [
            command(12, Pay, 4),
            command(16, Refund, 12),
            command(17, LoseReply, 16),
            command(25, Restart, 17),
            command(26, Retry, 17),
        ]
    );
    let chosen =
        |schedule: &[Decision<Task>]| schedule.iter().map(|d| d.chosen).collect::<Vec<_>>();
    assert_eq!(
        chosen(&first.schedules[25]),
        [Task::ReadBalance, Task::Crash]
    );
    assert_eq!(chosen(&reduced.schedules[3]), [Task::Crash]);
    assert_eq!(reduced.decisions(), 1);
    assert_eq!(reduced.observations.len(), 1 + 5 + 1);
    let end = reduced.observations.last().unwrap();
    assert_eq!(end.credits, BTreeMap::from([(4, 200)]));
    assert_eq!(end.lost.get(17), Err(ValueError::Consumed(17)));
    assert_eq!(first, original());
    for run in [&first, reduced] {
        stateful::replay(Refunds::default(), &run.commands, run).unwrap();
        let fixed = stateful::execute(Refunds::fixed(), &run.commands, &run.schedules).unwrap();
        assert_eq!(fixed.schedules, run.schedules);
        assert_eq!(fixed.commands, run.commands);
        assert_eq!(fixed.observations.last().unwrap().credits[&4], 100);
        assert!(
            fixed
                .observations
                .iter()
                .all(|s| s.credits.values().all(|&paid| paid == 100))
        );
        assert_eq!(
            stateful::replay(Refunds::fixed(), &run.commands, run),
            Err(Error::Outcome)
        );
    }
}

#[test]
fn a_flush_before_the_crash_preserves_the_receipt_even_in_the_broken_store() {
    let report = stateful::minimize(&original(), 200, Refunds::default).unwrap();
    let saved = report.recording;
    let mut schedules = saved.schedules.clone();
    schedules[3][0].chosen = Task::Flush;
    schedules[3].push(Decision {
        runnable: vec![Task::ReadBalance, Task::Crash],
        chosen: Task::Crash,
    });
    let flushed = stateful::execute(Refunds::default(), &saved.commands, &schedules).unwrap();
    assert_eq!(flushed.status, Status::Sampled);
    let end = flushed.observations.last().unwrap();
    assert_eq!(end.durable, BTreeSet::from([4]));
    assert_eq!(end.credits, BTreeMap::from([(4, 100)]));
}

#[test]
fn replay_binds_all_commands_and_checks_every_decision_including_forced_moves() {
    let saved = original();
    for index in 0..saved.commands.len() {
        let mut input = saved.commands.clone();
        input.remove(index);
        assert_eq!(
            stateful::replay(Refunds::default(), &input, &saved),
            Err(Error::Input)
        );
    }
    let execute = |schedules: &[Vec<Decision<Task>>]| {
        stateful::execute(Refunds::default(), &saved.commands, schedules).unwrap_err()
    };
    assert_eq!(execute(&saved.schedules[..26]), Error::Schedules);
    let index = saved
        .schedules
        .iter()
        .position(|trace| trace.len() == 3)
        .unwrap();
    let mut shorter = saved.schedules.clone();
    assert_eq!(shorter[index].pop().unwrap().runnable, [Task::Crash]);
    assert_eq!(
        execute(&shorter),
        Error::Schedule {
            command: index,
            mismatch: Mismatch::Truncated
        }
    );
    let mut longer = saved.schedules.clone();
    longer[index].push(saved.schedules[index][2].clone());
    assert_eq!(
        execute(&longer),
        Error::Schedule {
            command: index,
            mismatch: Mismatch::Trailing
        }
    );
    let mut changed = saved.schedules.clone();
    changed[index][0].runnable.pop();
    assert_eq!(
        execute(&changed),
        Error::Schedule {
            command: index,
            mismatch: Mismatch::RunnableChanged
        }
    );
    let mut forged = saved.schedules.clone();
    forged[index][2].chosen = Task::Flush;
    assert_eq!(
        execute(&forged),
        Error::Schedule {
            command: index,
            mismatch: Mismatch::NotRunnable
        }
    );
}

#[test]
fn changes_to_the_saved_kind_or_even_an_intermediate_observation_are_detected() {
    let mut saved = original();
    saved.status = Status::Failed("different");
    assert_eq!(
        stateful::replay(Refunds::default(), &saved.commands, &saved),
        Err(Error::Outcome)
    );
    assert!(matches!(
        stateful::minimize(&saved, 20, Refunds::default),
        Err(scenario::Error::DifferentFailure("duplicate payout"))
    ));
    for index in [0, 2, original().observations.len() - 1] {
        let mut saved = original();
        saved.observations[index].last_balance = Some(999);
        assert_eq!(
            stateful::replay(Refunds::default(), &saved.commands, &saved),
            Err(Error::Observations)
        );
        assert!(matches!(
            stateful::minimize(&saved, 20, Refunds::default),
            Err(scenario::Error::ReplayFailed(_))
        ));
    }
}

#[test]
fn preconditions_distinguish_absent_and_spent_handles_and_check_original_dependencies() {
    let input = [
        command(8, Pay, 4),
        command(10, Pay, 7),
        command(12, Refund, 8),
    ];
    let last = |step| {
        let mut commands = input.to_vec();
        commands.push(step);
        stateful::execute(Refunds::default(), &commands, &vec![vec![]; 4]).unwrap_err()
    };
    assert_eq!(
        last(command(14, Refund, 8)),
        Error::Value(ValueError::Consumed(8))
    );
    assert_eq!(
        last(command(14, Refund, 99)),
        Error::Value(ValueError::Missing(99))
    );
    let mut changed = command(14, Refund, 10);
    changed.requires.clear();
    for invalid in [
        changed,
        command(14, Pay, 4),
        command(14, Pay, 0),
        command(14, Retry, 12),
        command(8, Refund, 10),
    ] {
        assert!(matches!(last(invalid), Error::Invalid(_)));
    }
}

#[test]
fn the_seeded_fixed_store_uses_the_same_arguments_and_credits_each_payment_once() {
    for seed in 0..128 {
        let trial = stateful::run(seed, Limits::default(), Refunds::fixed()).unwrap();
        assert!(!matches!(trial.status, Status::Failed(_)));
        assert!(!trial.commands.is_empty());
        stateful::replay(Refunds::fixed(), &trial.commands, &trial).unwrap();
        let mut expected = BTreeMap::new();
        for cmd in &trial.commands {
            if cmd.operation.rule == Refund {
                let payment = &trial.commands[cmd.operation.input].operation;
                assert_eq!(payment.rule, Pay);
                assert_eq!(expected.insert(payment.input, 100), None);
            }
        }
        assert_eq!(trial.observations.last().unwrap().credits, expected);
    }
}
