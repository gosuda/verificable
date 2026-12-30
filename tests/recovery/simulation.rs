include!("../../examples/refund_recovery.rs");

use std::cell::RefCell;
use verificable::testing::cases::{Config, Interruption, ReplayError};

const REQUESTS: [Request; 2] = [(7, 100), (8, 50)];

verificable::dst_test!(refund, sim, refunds(), |input| recover(
    input,
    Order::Together
));

#[test]
fn generated_refunds_expose_and_replay_the_split_commit() {
    main().unwrap();
}

#[test]
fn recovery_reads_only_durable_records_and_rejects_a_truncated_one() {
    let mut faults = Plan::new().injector().unwrap();
    let mut log = Log::restart([b'P', 100]);
    log.append(&mut faults, "receipt", b"R").unwrap();
    let ledger = Ledger::read(&log).unwrap();
    assert_eq!(ledger.payouts, [100]);
    assert!(ledger.receipts.is_empty());
    log.sync(&mut faults, "sync").unwrap();
    let restarted = Log::restart(log.crash());
    assert!(Ledger::read(&restarted).is_err());
    faults.finish().unwrap();
}

fn control(order: Order, plan: Plan, restarts: usize) {
    let observations = RefCell::new(Vec::new());
    let report = Cases::fixed([(REQUESTS, plan)]).check(
        "refund",
        |input| sim::Runtime::new(recover(input.clone(), order)),
        |runtime| {
            let state = runtime.state();
            for event in &state.events {
                if let sim::Event::Observed(text) = event {
                    observations.borrow_mut().push(text.clone());
                }
            }
            state
        },
    );
    assert_eq!((report.status, report.paths), (Status::Passed, 1));
    let log = observations.into_inner();
    let count = |prefix: &str| log.iter().filter(|s| s.starts_with(prefix)).count();
    assert_eq!(count("crash "), restarts);
    assert_eq!(count("restart "), restarts);
    assert_eq!(count("reply="), 3);
    assert_eq!(
        log.last().unwrap(),
        "final Ledger { payouts: [100, 50], receipts: [(7, 100), (8, 50)] } paid=[(7, 100), (8, 50)]"
    );
}

#[test]
fn a_live_retry_or_a_crash_before_the_first_sync_is_safe_in_either_order() {
    for order in [Order::Together, Order::Split] {
        control(order, Plan::new(), 0);
        control(order, Plan::new().on("reply", 1, Action::LoseResponse), 0);
        control(order, Plan::new().on("before_sync", 1, Action::Fail), 1);
        control(order, Plan::new().on("sync", 1, Action::Fail), 1);
    }
}

#[test]
fn a_crash_after_both_records_are_durable_preserves_the_refund() {
    for (order, nth) in [(Order::Together, 1), (Order::Split, 2)] {
        control(order, Plan::new().on("after_sync", nth, Action::Fail), 1);
    }
}

#[test]
fn one_commit_survives_short_writes_and_repeated_restarts() {
    for point in ["payout", "receipt"] {
        let partial = Plan::new().on(point, 1, Action::PartialWrite(1));
        control(Order::Together, partial, 1);
    }
    control(
        Order::Together,
        Plan::new().on("sync", 1, Action::LoseResponse),
        1,
    );
    let repeated = Plan::new()
        .on("before_sync", 1, Action::Fail)
        .on("after_sync", 1, Action::Fail)
        .on("receipt", 3, Action::PartialWrite(1))
        .on("sync", 2, Action::Fail)
        .on("after_sync", 2, Action::Fail)
        .on("reply", 2, Action::LoseResponse);
    control(Order::Together, repeated, 5);
}

fn split(input: &Input) -> sim::Runtime {
    sim::Runtime::new(recover(input.clone(), Order::Split))
}

const DUPLICATE: &str = "expected [(7, 100), (8, 50)], paid [(7, 100), (7, 100), (8, 50)]";

#[test]
fn a_short_receipt_or_a_failed_second_sync_exposes_the_same_gap() {
    for plan in [
        Plan::new().on("receipt", 1, Action::PartialWrite(1)),
        Plan::new().on("before_sync", 2, Action::Fail),
        Plan::new().on("sync", 2, Action::Fail),
    ] {
        let report = Cases::fixed([(REQUESTS, plan)]).check("split", split, sim::Runtime::state);
        assert_eq!(report.status, Status::Failed);
        assert_eq!(
            report.first_failure.unwrap().kind(),
            &sim::Failure::Root(DUPLICATE.into())
        );
    }
}

#[test]
fn replay_checks_the_crash_plan_and_the_restarted_bytes() {
    let input = (REQUESTS, Plan::new().on("after_sync", 1, Action::Fail));
    let report = Cases::fixed([input.clone()]).check("split", split, sim::Runtime::state);
    assert_eq!((report.status, report.failures), (Status::Failed, 1));
    let failure = report.first_failure.unwrap();
    assert_eq!(failure.kind(), &sim::Failure::Root(DUPLICATE.into()));
    failure
        .replay_for("split", &input, split, sim::Runtime::state)
        .unwrap();
    let other = (REQUESTS, Plan::new().on("before_sync", 1, Action::Fail));
    assert!(matches!(
        failure.replay_for("split", &other, split, sim::Runtime::state),
        Err(ReplayError::Input)
    ));

    // The same input, decisions and violation with a different observation.
    let changed = |runtime: &sim::Runtime| {
        let mut state = runtime.state();
        for event in &mut state.events {
            if let sim::Event::Observed(text) = event
                && text.starts_with("restart ")
            {
                assert_eq!(text, "restart Log { durable: [80, 100], pending: [] }");
                *text = text.replace("100", "101");
            }
        }
        state
    };
    assert!(matches!(
        failure.replay_for("split", &input, split, changed),
        Err(ReplayError::States)
    ));
}

#[test]
fn invalid_or_unreached_faults_never_pass_and_a_step_limit_is_incomplete() {
    for plan in [
        Plan::new().on("sync", 1, Action::PartialWrite(1)),
        Plan::new().on("after_sync", 3, Action::Fail),
    ] {
        let report = Cases::fixed([(REQUESTS, plan)]).check(
            "together",
            |input| sim::Runtime::new(recover(input.clone(), Order::Together)),
            sim::Runtime::state,
        );
        assert_eq!(report.status, Status::Failed);
        assert!(matches!(
            report.first_failure.unwrap().kind(),
            sim::Failure::Root(_)
        ));
    }
    let report = refunds()
        .with(Config {
            max_steps: 1,
            ..Config::default()
        })
        .check("split", split, sim::Runtime::state);
    assert_eq!(report.status, Status::Interrupted);
    assert_eq!(report.interruption, Some(Interruption::StepLimit));
    assert!(report.first_failure.is_none());
}
