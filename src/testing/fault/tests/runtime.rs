use super::*;
use crate::testing::{
    cases::{Config, ModelFailure, ReplayError, Status},
    sim,
};

type Input = (u8, Plan);

async fn refund(
    id: u8,
    mut faults: Injector,
    once: bool,
    wait: impl AsyncFn(),
) -> Result<(), String> {
    let mut payments = Vec::new();
    let save = async |payments: &mut Vec<u8>| {
        wait().await;
        if !once || !payments.contains(&id) {
            payments.push(id);
        }
        Ok::<_, &str>(100)
    };
    let first = faults.call_async(SAVE, || save(&mut payments)).await;
    assert_eq!(first, Err(Error::ResponseLost));
    assert_eq!(payments, [id]);
    let receipt = faults.call_async(SAVE, || save(&mut payments)).await;
    assert_eq!(receipt, Ok(100));
    assert_eq!(faults.trace()[0].outcome, Outcome::ResponseLost);
    assert_eq!(faults.trace()[1].outcome, Outcome::Returned);
    faults.finish().unwrap();
    if payments.len() != 1 {
        return Err("paid twice".into());
    }
    Ok(())
}

fn simulated(input: &Input) -> sim::Runtime {
    let (id, plan) = input.clone();
    sim::Runtime::new(async move {
        let faults = plan.sim_injector().unwrap();
        let once = sim::choose(2).await == 0;
        refund(id, faults, once, sim::task::yield_now).await
    })
}

#[test]
fn a_generated_refund_replays_in_sim_and_retries_on_real_tokio() {
    let cases = Cases::generate(|g| (g.any::<u8>(), Plan::new().on(SAVE, 1, Action::LoseResponse)))
        .with(Config {
            cases: 2,
            ..Config::default()
        });
    let report = cases.check("refund", simulated, sim::Runtime::state);
    assert_eq!(report.status, Status::Failed);
    assert_eq!((report.paths, report.failures), (2, 1));
    let failure = report.first_failure.unwrap();
    assert_eq!(failure.kind(), &sim::Failure::Root("paid twice".into()));
    type Record = ModelFailure<Input, sim::Runtime, sim::State>;
    let saved = Record::decode(&failure.encode().unwrap()).unwrap();
    saved
        .replay_for("refund", failure.input(), simulated, sim::Runtime::state)
        .unwrap();
    let (id, plan) = saved.input();
    let other = (*id, Plan::new().on(SAVE, 1, Action::Fail));
    assert!(matches!(
        saved.replay_for("refund", &other, simulated, sim::Runtime::state),
        Err(ReplayError::Input)
    ));

    let runtime = tokio::runtime::Builder::new_current_thread()
        .build()
        .unwrap();
    for once in [false, true] {
        let result = runtime.block_on(refund(
            *id,
            plan.injector().unwrap(),
            once,
            tokio::task::yield_now,
        ));
        assert_eq!(
            result,
            if once {
                Ok(())
            } else {
                Err("paid twice".into())
            }
        );
    }
}

#[test]
fn replay_rejects_changed_faults_even_with_the_same_schedule_and_failure() {
    fn start(plan: &Plan, point: &'static str, result: Result<(), ()>) -> sim::Runtime {
        let plan = plan.clone();
        sim::Runtime::new(async move {
            let mut faults = plan.sim_injector().unwrap();
            let _ = faults.call(point, || result);
            faults.finish().unwrap();
            Err("same failure".into())
        })
    }
    let failure = Cases::fixed([Plan::new()])
        .check("save", |p| start(p, SAVE, Ok(())), sim::Runtime::state)
        .first_failure
        .unwrap();
    let changed = Plan::new().on(SAVE, 1, Action::Fail);
    for (plan, point, result) in [
        (failure.input(), "other", Ok(())),
        (failure.input(), SAVE, Err(())),
        (&changed, SAVE, Ok(())),
    ] {
        assert!(matches!(
            failure.replay("save", |_| start(plan, point, result), sim::Runtime::state),
            Err(ReplayError::States)
        ));
    }
}

#[test]
fn replay_binds_the_plan_even_if_the_path_fails_before_the_first_call() {
    fn start(plan: &Plan) -> sim::Runtime {
        let plan = plan.clone();
        sim::Runtime::new(async move {
            let faults = plan.sim_injector().unwrap();
            assert!(matches!(faults.finish(), Err(PlanError::NotApplied { .. })));
            Err("refund rejected before save".into())
        })
    }
    let failure = Cases::fixed([Plan::new().on(SAVE, 1, Action::LoseResponse)])
        .check("early", start, sim::Runtime::state)
        .first_failure
        .unwrap();
    let other = Plan::new().on(SAVE, 1, Action::Fail);
    assert!(matches!(
        failure.replay("early", |_| start(&other), sim::Runtime::state),
        Err(ReplayError::States)
    ));
}

#[test]
fn replay_checks_the_point_even_when_a_timeout_drops_the_call() {
    fn start(point: &'static str) -> sim::Runtime {
        sim::Runtime::new(async move {
            let mut faults = Plan::new().sim_injector().unwrap();
            let call = faults.call_async(point, std::future::pending::<Result<(), ()>>);
            let timeout = sim::time::timeout(sim::time::Duration::from_secs(1), call);
            assert!(timeout.await.is_err());
            assert!(matches!(faults.finish(), Err(PlanError::Unfinished { .. })));
            Err("timed out".into())
        })
    }
    let failure = Cases::fixed([()])
        .check("timeout", |_| start(SAVE), sim::Runtime::state)
        .first_failure
        .unwrap();
    assert_eq!(failure.kind(), &sim::Failure::Root("timed out".into()));
    assert!(matches!(
        failure.replay("timeout", |_| start("other"), sim::Runtime::state),
        Err(ReplayError::States)
    ));
}
