// cargo run --locked --features tokio --example transactions
// On macOS, compare the retry with a local database using
// cargo test --locked --features tokio --test transactions_sqlite -- --nocapture
//
// To register a controlled case, copy this file and transactions/retry.rs
// under tests/fixtures and put these lines in tests/verificable_dst.rs.
// include!("fixtures/transactions.rs");
// verificable::dst_test!(cap, sim, Cases::fixed([(100, [70, 70])]),
//     |input| check_cap(input, Isolation::Serializable));
// Switch to Isolation::Snapshot to see the failure and --dst-replay command.

#[path = "transactions/retry.rs"]
mod retry;

use verificable::testing::{
    cases::{Cases, Status},
    history::Verdict,
    sim,
    transaction::{Commit, CommitAction, Isolation, Store},
};

type Input = (u32, [u32; 2]); // order limit and the two requested amounts

#[derive(Debug, PartialEq, Eq)]
struct Refunds {
    // Reads and outcome per payment method. None means an explicit rollback.
    attempts: [([u32; 2], Option<Commit>); 2],
    paid: [u32; 2],
    serializable: bool,
}

async fn refunds((limit, amounts): Input, level: Isolation) -> Result<Refunds, String> {
    let store = Store::new(level, [(0, 0u32), (1, 0)]);
    let [card, cash] = [0, 1].map(|method| {
        let store = store.clone();
        sim::spawn(async move {
            let mut tx = store.begin();
            let seen = [0, 1].map(|key| tx.read(&key).unwrap());
            let total = seen.map(u64::from).into_iter().sum::<u64>();
            if total + u64::from(amounts[method]) > u64::from(limit) {
                tx.rollback();
                return (seen, None);
            }
            tx.write(method, amounts[method]);
            (seen, Some(tx.commit().await))
        })
    });
    let attempts = [
        card.await.map_err(|e| e.to_string())?,
        cash.await.map_err(|e| e.to_string())?,
    ];
    // This store uses begin snapshots at both levels. Check those first.
    // Then ask whether a single serial order explains the same reads.
    store.check_snapshot().map_err(|e| e.to_string())?;
    let report = store.check_serializable(4);
    sim::observe(format!("serial check {report:?}"));
    let serializable = match report.verdict {
        Verdict::Witness(_) => true,
        Verdict::Violation(_) if level == Isolation::Snapshot => false,
        other => return Err(format!("unexpected serial check {other:?}")),
    };
    let rows = store.snapshot();
    let result = Refunds {
        attempts,
        paid: [rows[&0], rows[&1]],
        serializable,
    };
    sim::observe(format!("refunds {result:?}"));
    Ok(result)
}

async fn check_cap(input: Input, level: Isolation) -> Result<(), String> {
    let result = refunds(input, level).await?;
    let paid = result.paid.map(u64::from).into_iter().sum::<u64>();
    if paid > u64::from(input.0) {
        return Err(format!("limit={} paid={paid}", input.0));
    }
    Ok(())
}

async fn check_retry(request: retry::Request, save_id: bool) -> Result<(), String> {
    let faults = [CommitAction::LoseResponse, CommitAction::Disconnect];
    let (paid, receipt) = retry::simulate(request, save_id, &faults).await?;
    let cents = u64::from(request.1);
    if receipt != save_id.then_some(cents) {
        return Err(format!("unexpected receipt {receipt:?}"));
    }
    if paid != cents {
        return Err(format!(
            "request={} expected={cents} paid={paid}",
            request.0
        ));
    }
    Ok(())
}

fn run<T: Clone + Eq>(
    name: &str,
    input: T,
    start: impl Fn(&T) -> sim::Runtime,
    expected_failure: Option<&str>,
) -> Result<(), Box<dyn std::error::Error>> {
    let report = Cases::fixed([input.clone()]).check(name, &start, sim::Runtime::state);
    assert!(!report.interrupted && report.samples == 0);
    if let Some(reason) = expected_failure {
        assert_eq!(report.status, Status::Failed);
        let first = report.first_failure.as_ref().ok_or("missing failure")?;
        for record in std::iter::once(first).chain(report.shrunk.as_ref()) {
            assert_eq!(record.kind(), &sim::Failure::Root(reason.into()));
            record.replay_for(name, &input, &start, sim::Runtime::state)?;
        }
        println!(
            "{name} failed on {}/{} paths ({reason}), replayed {} decisions and observations",
            report.failures,
            report.paths,
            first.trace().len()
        );
    } else {
        assert_eq!(report.status, Status::Passed);
        println!("{name} passed on all {} paths", report.paths);
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input = (100, [70, 70]);
    let cap = |level| move |&input: &Input| sim::Runtime::new(check_cap(input, level));
    run("serializable", input, cap(Isolation::Serializable), None)?;
    run(
        "snapshot",
        input,
        cap(Isolation::Snapshot),
        Some("limit=100 paid=140"),
    )?;

    let request = (7, 70);
    let retry =
        |save_id| move |&input: &retry::Request| sim::Runtime::new(check_retry(input, save_id));
    run("saved ID", request, retry(true), None)?;
    run(
        "no ID",
        request,
        retry(false),
        Some("request=7 expected=70 paid=140"),
    )
}
