// cargo run --locked --features tokio --example tokio_refund
// The server credits the refund before the customer receives its response.
// A timeout can trigger a retry even when the original refund succeeded.
//
// To try both checks in your own crate, enable Verificable's tokio feature,
// copy this file to tests/fixtures/tokio_refund.rs and put these lines in
// tests/verificable_dst.rs. Change OncePerId to EveryAttempt to see the bug.
// use verificable::testing::dst::tokio;
// include!("fixtures/tokio_refund.rs");
// verificable::dst_test!(refund_real, tokio, requests(), real);
// verificable::dst_test!(refund_sim, sim, requests(), |r| simulated(r, Policy::OncePerId));
use std::{collections::BTreeSet, future::Future, time::Duration};
use verificable::testing::{
    cases::{Cases, Failure, Status},
    sim,
};

type Request = (u64, u64); // request ID, cents
const DELAY: Duration = Duration::from_millis(10);

fn requests() -> Cases<'static, Request> {
    Cases::generate(|g| (g.number(999) + 1, g.number(9_900) + 100)).seed(42)
}

#[derive(Clone, Copy, PartialEq)]
enum Policy {
    OncePerId,
    EveryAttempt,
}

#[derive(Debug, PartialEq)]
enum First {
    Response,
    Timeout,
}

// Both runtimes run this code. Only the race between the two timers changes.
async fn refund(
    (id, cents): Request,
    policy: Policy,
    wait: impl Future<Output = First>,
) -> (First, u64) {
    let mut seen = BTreeSet::new();
    let mut paid = 0;
    let mut credit = |key| {
        if policy == Policy::EveryAttempt || seen.insert(key) {
            paid += cents;
        }
    };

    credit(id);
    let first = wait.await;
    if first == First::Timeout {
        credit(id);
    }
    (first, paid)
}

fn check((id, cents): Request, (first, paid): (First, u64)) -> Result<(), String> {
    if paid != cents {
        return Err(format!("{first:?} id={id} expected={cents} paid={paid}"));
    }
    Ok(())
}

async fn real(request: Request) -> Result<(), String> {
    let wait = async {
        let deadline = tokio::time::Instant::now() + DELAY;
        tokio::select! {
            _ = tokio::time::sleep_until(deadline) => First::Response,
            _ = tokio::time::sleep_until(deadline) => First::Timeout,
        }
    };
    check(request, refund(request, Policy::OncePerId, wait).await)
}

async fn simulated(request: Request, policy: Policy) -> Result<(), String> {
    let wait = async {
        let deadline = sim::time::Instant::now() + DELAY;
        sim::select! {
            _ = sim::time::sleep_until(deadline) => First::Response,
            _ = sim::time::sleep_until(deadline) => First::Timeout,
        }
    };
    let receipt = refund(request, policy, wait).await;
    sim::observe(format!("request={request:?} receipt={receipt:?}"));
    check(request, receipt)
}

type ResultBox = Result<(), Box<dyn std::error::Error>>;

fn run_tokio(request: Request) -> ResultBox {
    // Pausing the clock avoids wall-clock waits. Either timer can still win.
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()?
        .block_on(real(request))?;
    Ok(())
}

fn main() -> ResultBox {
    let batch = requests().prepare();
    let count = batch.inputs().len();
    assert!(batch.error.is_none() && !batch.exhausted);
    let first_request = batch.inputs().next().ok_or("no refund requests")?;
    for &request in batch.inputs() {
        run_tokio(request)?;
    }
    println!("Tokio current_thread once per ID: {count} inputs passed");

    let once = |&r: &Request| sim::Runtime::new(simulated(r, Policy::OncePerId));
    let correct = batch.check("once-per-id-v1", once, sim::Runtime::state);
    assert_eq!(correct.status, Status::Sampled); // Generated inputs.
    assert_eq!((correct.inputs, correct.samples), (count, 0));
    println!(
        "sim once per ID: {count} inputs, {} paths passed",
        correct.paths
    );

    // Every input is positive, so the first one already exposes the bug.
    const BUG: &str = "every-attempt-v1";
    let every = |&r: &Request| sim::Runtime::new(simulated(r, Policy::EveryAttempt));
    let broken = batch.check(BUG, every, sim::Runtime::state);
    assert_eq!((broken.status, broken.inputs), (Status::Failed, 1));
    assert!(!broken.interrupted && broken.samples == 0 && broken.failures < broken.paths);
    let failure = broken.first_failure.unwrap();
    let &(id, cents) = first_request;
    let reason = format!("Timeout id={id} expected={cents} paid={}", 2 * cents);
    assert_eq!(failure.kind(), &sim::Failure::Root(reason.clone()));
    println!(
        "sim every attempt: {reason} ({} of {} paths failed)",
        broken.failures, broken.paths
    );

    // Load the concrete input and all choices, including forced steps.
    type Saved = Failure<Request, sim::Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&failure.encode()?)?;
    saved.replay_for(BUG, first_request, every, sim::Runtime::state)?;
    let steps: Vec<_> = saved.trace().iter().map(|d| d.chosen).collect();
    println!(
        "sim exact replay: input={:?} decisions={steps:?}",
        saved.input()
    );

    run_tokio(*saved.input())?;
    println!(
        "Tokio input only: {:?} passed with deduplication, order may differ",
        saved.input()
    );
    Ok(())
}
