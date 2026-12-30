#![cfg(feature = "tokio")]

include!("../examples/fault_refund.rs");

use verificable::testing::{
    cases::{ReplayError, Status},
    fault::PlanError,
};

#[path = "fault_refund/consumer.rs"]
mod consumer;

#[tokio::test]
async fn retrying_a_committed_refund_only_pays_once_per_id() {
    let input = (
        (7, 100),
        Plan::new().on("refund.save", 1, Action::LoseResponse),
    );
    let check = |policy| refund(input.clone(), Engine::Tokio, policy);
    assert_eq!(check(Policy::OncePerId).await, Ok(()));
    assert_eq!(
        check(Policy::EveryAttempt).await,
        Err("id=7 expected=100 paid=200".into())
    );
}

#[tokio::test]
async fn a_lost_response_does_not_hide_a_conflicting_retry() {
    let mut store = Store::new(Engine::Tokio, Policy::OncePerId);
    let plan = Plan::new().on("refund.save", 1, Action::LoseResponse);
    let mut faults = plan.injector().unwrap();
    let first = faults
        .call_async("refund.save", || store.save((7, 100)))
        .await;
    assert!(matches!(first, Err(Error::ResponseLost)));
    assert_eq!(store.paid, 100);
    let changed = faults
        .call_async("refund.save", || store.save((7, 200)))
        .await;
    assert!(matches!(
        changed,
        Err(Error::Operation("refund amount changed"))
    ));
    faults.finish().unwrap();
    assert_eq!(store.paid, 100);
    assert_eq!(store.save((7, 100)).await, Ok((7, 100)));
    assert_eq!(store.paid, 100);
    assert_eq!(store.save((8, 100)).await, Ok((8, 100)));
    assert_eq!(store.paid, 200);
}

#[test]
fn exact_replay_binds_the_fault_plan_and_observations() {
    let start =
        |input: &Input| sim::Runtime::new(refund(input.clone(), Engine::Sim, Policy::EveryAttempt));
    let report = requests().check("refund", start, sim::Runtime::state);
    assert_eq!((report.status, report.failures), (Status::Failed, 1));
    let failure = report.first_failure.unwrap();
    assert_eq!(
        failure.kind(),
        &sim::Failure::Root("id=7 expected=100 paid=200".into())
    );
    let request = (7, 100);
    let plan = Plan::new().on("refund.save", 1, Action::LoseResponse);
    let input = (request, plan.clone());
    failure
        .replay_for("refund", &input, start, sim::Runtime::state)
        .unwrap();

    let missed = PlanError::NotApplied {
        point: "refund.save".into(),
        nth: 3,
        action: Action::Fail,
    };
    for (changed, expected) in [
        (
            Plan::new().on("refund.save", 1, Action::Fail),
            "expected a lost response, got Err(Injected)".into(),
        ),
        (plan.on("refund.save", 3, Action::Fail), missed.to_string()),
    ] {
        let other = (request, changed);
        assert!(matches!(
            failure.replay_for("refund", &other, start, sim::Runtime::state),
            Err(ReplayError::Input)
        ));
        let result = Cases::fixed([other]).check("refund", start, sim::Runtime::state);
        assert_eq!(
            result.first_failure.unwrap().kind(),
            &sim::Failure::Root(expected)
        );
    }

    let changed = |input: &Input| {
        let input = input.clone();
        sim::Runtime::new(async move {
            sim::observe("ledger changed");
            refund(input, Engine::Sim, Policy::EveryAttempt).await
        })
    };
    assert!(matches!(
        failure.replay_for("refund", &input, changed, sim::Runtime::state),
        Err(ReplayError::States)
    ));
}
