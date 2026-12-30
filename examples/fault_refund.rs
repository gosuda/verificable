// cargo run --locked --features tokio --example fault_refund
//
// A store can commit a refund even if the caller never gets the receipt.
// Retry with the same ID and check the total paid, even when the receipt looks right.
//
// To register both checks, enable Verificable's tokio feature, copy this file
// to tests/fixtures/fault_refund.rs and put these lines in tests/verificable_dst.rs.
// Change OncePerId to EveryAttempt to reproduce the double payment.
// include!("fixtures/fault_refund.rs");
// verificable::dst_test!(live, tokio, requests(), |r| refund(r, Engine::Tokio, Policy::OncePerId));
// verificable::dst_test!(controlled, sim, requests(), |r| refund(r, Engine::Sim, Policy::OncePerId));
use std::collections::BTreeMap;
use verificable::testing::{
    cases::Cases,
    dst::tokio,
    fault::{Action, Error, Outcome, Plan},
    sim,
};

type Request = (u64, u32); // refund ID, cents
type Input = (Request, Plan);

fn requests() -> Cases<'static, Input> {
    let request = (7, 100);
    let plan = Plan::new().on("refund.save", 1, Action::LoseResponse);
    Cases::fixed([(request, plan)])
}

#[derive(Clone, Copy)]
enum Engine {
    Tokio,
    Sim,
}

#[derive(Clone, Copy, PartialEq)]
enum Policy {
    OncePerId,
    EveryAttempt,
}

struct Store {
    engine: Engine,
    policy: Policy,
    receipts: BTreeMap<u64, u32>,
    paid: u64,
}

impl Store {
    fn new(engine: Engine, policy: Policy) -> Self {
        Self {
            engine,
            policy,
            receipts: BTreeMap::new(),
            paid: 0,
        }
    }

    async fn save(&mut self, (id, cents): Request) -> Result<Request, &'static str> {
        match self.engine {
            Engine::Tokio => tokio::task::yield_now().await,
            Engine::Sim => sim::task::yield_now().await,
        }
        if let Some(&previous) = self.receipts.get(&id) {
            if previous != cents {
                return Err("refund amount changed");
            }
            if self.policy == Policy::OncePerId {
                return Ok((id, previous));
            }
        }
        self.paid += u64::from(cents);
        self.receipts.insert(id, cents);
        Ok((id, cents))
    }
}

async fn refund((request, plan): Input, engine: Engine, policy: Policy) -> Result<(), String> {
    // Counters and receipts start fresh on every path, including replay.
    let mut store = Store::new(engine, policy);
    let mut faults = match engine {
        Engine::Tokio => plan.injector(),
        Engine::Sim => plan.sim_injector(),
    }
    .map_err(|e| e.to_string())?;

    let first = faults
        .call_async("refund.save", || store.save(request))
        .await;
    if !matches!(first, Err(Error::ResponseLost)) {
        return Err(format!("expected a lost response, got {first:?}"));
    }
    let (id, cents) = request;
    assert_eq!(store.paid, u64::from(cents));

    let receipt = faults
        .call_async("refund.save", || store.save(request))
        .await
        .map_err(|e| e.to_string())?;
    faults.finish().map_err(|e| e.to_string())?;
    assert_eq!(receipt, request);
    let trace = faults.trace();
    assert_eq!(trace.len(), 2);
    assert_eq!(trace[0].outcome, Outcome::ResponseLost);
    assert_eq!(trace[1].outcome, Outcome::Returned);

    let paid = store.paid;
    if let Engine::Sim = engine {
        // The injector records the calls. Record the application state too.
        sim::observe(format!("receipt={receipt:?} paid={paid}"));
    }
    if paid != u64::from(cents) {
        return Err(format!("id={id} expected={cents} paid={paid}"));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    use verificable::testing::cases::{Failure, Status};

    let batch = requests().prepare();
    let input = batch.inputs().next().ok_or("missing refund input")?;
    let ((id, cents), plan) = input;
    println!("input id={id} cents={cents} plan={plan:?}");

    let runtime = tokio::runtime::Builder::new_current_thread().build()?;
    runtime.block_on(refund(input.clone(), Engine::Tokio, Policy::OncePerId))?;
    let simulate =
        |policy| move |input: &Input| sim::Runtime::new(refund(input.clone(), Engine::Sim, policy));
    let correct = batch.check(
        "once-per-id",
        simulate(Policy::OncePerId),
        sim::Runtime::state,
    );
    assert_eq!((correct.status, correct.inputs), (Status::Passed, 1));
    println!("Tokio and sim once per ID paid={cents}");

    let broken = simulate(Policy::EveryAttempt);
    let report = batch.check("every-attempt", broken, sim::Runtime::state);
    assert_eq!(report.status, Status::Failed);
    let failure = report.first_failure.unwrap();
    let reason = format!("id={id} expected={cents} paid={}", 2 * u64::from(*cents));
    assert_eq!(failure.kind(), &sim::Failure::Root(reason.clone()));
    println!("sim every attempt {reason}");

    type Saved = Failure<Input, sim::Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&failure.encode()?)?;
    saved.replay_for("every-attempt", input, broken, sim::Runtime::state)?;
    println!("sim exact replay matched {} decisions", saved.trace().len());

    let retry = refund(saved.input().clone(), Engine::Tokio, Policy::EveryAttempt);
    assert_eq!(runtime.block_on(retry), Err(reason.clone()));
    println!("Tokio input only {reason}");
    Ok(())
}
