// cargo verificable --edition 2024 cases/refund_history.rs
// cargo run --locked --features tokio --example refund_history
//
// Lean checks one sequential refund for every u32 balance and amount.
// The simulation below tests two requests of 7,000 against 10,000 at
// explicit yield points. It makes no claim about other inputs or OS threads.
//
// To register the scenario, keep both files at these relative paths. Use
// Verificable with the tokio feature and hax-lib = "=0.5.1" as dev-dependencies.
// Put these two lines in tests/verificable_dst.rs.
// include!("../examples/refund_history.rs");
// verificable::dst_test!(refunds, sim, requests(), |r| scenario(r, Update::Atomic));
// Use Update::Split to see the failure and its --dst-replay command.
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};
use verificable::testing::{
    cases::{Cases, Failure, Status},
    history::{History, Verdict},
    sim,
};

#[path = "../cases/refund_history.rs"]
pub(crate) mod sequential;

type Input = (u32, [u32; 2]);

fn requests() -> Cases<'static, Input> {
    Cases::fixed([(10_000, [7_000, 7_000])])
}

#[derive(Clone, Copy)]
enum Update {
    Atomic,
    Split,
}

async fn scenario((initial, amounts): Input, update: Update) -> Result<(), String> {
    let balance = Rc::new(Cell::new(initial));
    let history = Rc::new(RefCell::new(History::simulated()));
    let buyers = [0, 1].map(|i| {
        let balance = balance.clone();
        let history = history.clone();
        let amount = amounts[i];
        let id = i as u64 + 1;
        sim::spawn(async move {
            history.borrow_mut().invoke(id, amount);
            let snapshot = balance.get();
            sim::task::yield_now().await;
            // One poll can read and debit together. The split update uses
            // a stale read if the other buyer has just been approved.
            let available = match update {
                Update::Atomic => balance.get(),
                Update::Split => snapshot,
            };
            let approved = amount != 0 && available >= amount;
            if approved {
                balance.set(available - amount);
            }
            history.borrow_mut().respond(id, approved);
        })
    });
    for buyer in buyers {
        buyer.await.map_err(|e| e.to_string())?;
    }
    let remaining = balance.get();
    sim::observe(format!("balance {initial} -> {remaining}"));

    // Two choices for the first call and one continuation each. Only
    // the sequential model invokes the function checked by Lean.
    let report = history
        .borrow()
        .check(initial, remaining, 4, |state, &amount| {
            Ok(sequential::refund(state, amount))
        });
    match report.verdict {
        Verdict::Witness(order) => {
            sim::observe(format!("witness {order:?}"));
            Ok(())
        }
        Verdict::Violation(conflict) => Err(format!("balance={remaining}, {conflict}")),
        other => Err(format!("history check inconclusive ({other:?})")),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let batch = requests().prepare();
    let input = batch.inputs().next().ok_or("missing input")?;
    let start = |update| move |&input: &Input| sim::Runtime::new(scenario(input, update));
    let atomic = batch.check("atomic-v1", start(Update::Atomic), sim::Runtime::state);
    assert_eq!(atomic.status, Status::Passed);
    println!(
        "atomic {input:?}: {} paths, each with a witness",
        atomic.paths
    );

    let split = start(Update::Split);
    let broken = batch.check("split-v1", split, sim::Runtime::state);
    assert_eq!(broken.status, Status::Failed);
    assert!(!broken.interrupted);
    let failure = broken.first_failure.ok_or("missing failure")?;
    let sim::Failure::Root(reason) = failure.kind() else {
        return Err("unexpected simulation failure".into());
    };
    assert_eq!(
        reason,
        "balance=3000, after [1], call 2 expected false, observed true"
    );
    println!(
        "split: {} of {} paths failed, first {reason}",
        broken.failures, broken.paths
    );

    type Saved = Failure<Input, sim::Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&failure.encode()?)?;
    saved.replay_for("split-v1", input, split, sim::Runtime::state)?;
    println!(
        "replayed {} decisions and matched all observations",
        saved.trace().len()
    );
    Ok(())
}
