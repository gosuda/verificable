// cargo run --locked --features tokio --example refund_recovery
//
// A payout is a credit in this one local ledger. A sync commits all staged
// bytes together. This cannot make a payment at an external bank atomic.
// One writer handles requests serially, yielding between attempts. The
// input plan chooses the crash points, including faults on a later request.
//
// To register the property with the tokio feature, copy this file to
// tests/fixtures/refund_recovery.rs and put these in tests/verificable_dst.rs.
// Change Together to Split to reproduce a duplicate and use --dst-replay.
// include!("fixtures/refund_recovery.rs");
// verificable::dst_test!(refund, sim, refunds(), |input| recover(input, Order::Together));

use std::io;
use verificable::testing::{
    cases::{Cases, Failure, Status},
    fault::{Action, Error, Injector, Plan},
    sim,
    storage::Log,
};

type Request = (u8, u8); // ID, cents
type Input = ([Request; 2], Plan);

fn refunds() -> Cases<'static, Input> {
    Cases::generate(|g| {
        let other = (g.any::<u8>(), 1 + g.number(254) as u8);
        let nth = 1 + g.number(1) as usize;
        let plan = Plan::new();
        let plan = match g.number(6) {
            0 => plan.on("after_sync", nth, Action::Fail),
            1 => plan.on("before_sync", nth, Action::Fail),
            2 => plan.on("receipt", nth, Action::PartialWrite(1)),
            3 => plan.on("sync", nth, Action::Fail),
            4 => plan.on("reply", nth, Action::LoseResponse),
            5 => plan
                .on("before_sync", nth, Action::Fail)
                .on("after_sync", nth, Action::Fail),
            _ => plan,
        };
        ([(7, 100), other], plan)
    })
    .requires(|([a, b], _)| a.0 != b.0)
    .seed(42)
}

#[derive(Clone, Copy, PartialEq)]
enum Order {
    Split,
    Together,
}

#[derive(Debug, Default)]
struct Ledger {
    payouts: Vec<u8>,
    receipts: Vec<Request>,
}

impl Ledger {
    // The payout records only the amount. A receipt assigns an ID to
    // the preceding payout. A crash can leave a credit with no receipt.
    fn read(log: &Log) -> Result<Self, String> {
        let mut ledger = Self::default();
        let mut preceding = None;
        for record in log.durable().chunks(2) {
            match *record {
                [b'P', cents] => {
                    ledger.payouts.push(cents);
                    preceding = Some(cents);
                }
                [b'R', id] => {
                    let cents = preceding.take().ok_or("receipt without payout")?;
                    ledger.receipts.push((id, cents));
                }
                _ => return Err(format!("invalid durable record {record:?}")),
            }
        }
        Ok(ledger)
    }
}

enum Save {
    Complete,
    Interrupted,
}

fn save(
    log: &mut Log,
    faults: &mut Injector,
    order: Order,
    (id, cents): Request,
) -> Result<Save, Error<io::Error>> {
    for (point, record) in [("payout", [b'P', cents]), ("receipt", [b'R', id])] {
        if log.append(faults, point, &record)? != record.len() {
            return Ok(Save::Interrupted);
        }
        // Split exposes a durable credit before the deduplication record.
        // A failure at either checkpoint stops the writer at that boundary.
        if order == Order::Split || point == "receipt" {
            faults.call("before_sync", || Ok(()))?;
            log.sync(faults, "sync")?;
            faults.call("after_sync", || Ok(()))?;
        }
    }
    Ok(Save::Complete)
}

async fn recover((requests, plan): Input, order: Order) -> Result<(), String> {
    let mut log = Log::default();
    let mut faults = plan.sim_injector().map_err(|e| e.to_string())?;
    let mut paid = Vec::new();
    // Also repeat the first request after a different refund has completed.
    for request in [requests[0], requests[1], requests[0]] {
        loop {
            sim::task::yield_now().await;
            let ledger = Ledger::read(&log)?;
            sim::observe(format!("request={request:?} recovered={ledger:?}"));
            let receipt = if let Some(&saved) = ledger.receipts.iter().find(|r| r.0 == request.0) {
                saved
            } else {
                match save(&mut log, &mut faults, order, request) {
                    Ok(Save::Complete) => *Ledger::read(&log)?
                        .receipts
                        .last()
                        .ok_or("no durable receipt")?,
                    Ok(Save::Interrupted) | Err(Error::Injected | Error::ResponseLost) => {
                        // Abandon short writes and failed or unacknowledged syncs.
                        sim::observe(format!("crash {log:?}"));
                        log = Log::restart(log.crash());
                        sim::observe(format!("restart {log:?}"));
                        continue;
                    }
                    Err(e) => return Err(e.to_string()),
                }
            };
            if receipt != request {
                return Err(format!("wrong receipt {receipt:?} for {request:?}"));
            }
            // Losing just the reply leaves this writer alive.
            match faults.call("reply", || Ok::<_, io::Error>(receipt)) {
                Ok(reply) => {
                    sim::observe(format!("reply={reply:?} {log:?}"));
                    break;
                }
                Err(Error::ResponseLost) => continue,
                Err(e) => return Err(e.to_string()),
            }
        }
        // Only the test knows which request was in flight. Count every
        // new credit since the previous reply, including abandoned ones.
        for &cents in Ledger::read(&log)?.payouts.iter().skip(paid.len()) {
            paid.push((request.0, cents));
        }
    }
    faults.finish().map_err(|e| e.to_string())?;
    let ledger = Ledger::read(&log)?;
    sim::observe(format!("final {ledger:?} paid={paid:?}"));
    if ledger.receipts != requests {
        return Err(format!("wrong receipts {:?}", ledger.receipts));
    }
    if paid != requests {
        return Err(format!("expected {requests:?}, paid {paid:?}"));
    }
    if ledger.payouts != requests.map(|(_, cents)| cents) {
        return Err(format!("wrong durable payouts {:?}", ledger.payouts));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let batch = refunds().prepare();
    let run = |order| move |input: &Input| sim::Runtime::new(recover(input.clone(), order));
    let safe = batch.check("together", run(Order::Together), sim::Runtime::state);
    assert_eq!(safe.status, Status::Sampled);
    println!(
        "together seed={} inputs={} paths={} steps={} paid once per ID",
        safe.seed, safe.inputs, safe.paths, safe.steps
    );

    let split = run(Order::Split);
    let report = batch.check("split", split, sim::Runtime::state);
    assert_eq!(report.status, Status::Failed);
    let failure = report.first_failure.unwrap();
    let input = batch.inputs().next().unwrap();
    let ([a, b], plan) = input;
    assert_eq!(plan, &Plan::new().on("after_sync", 1, Action::Fail));
    let reason = format!("expected {:?}, paid {:?}", [a, b], [a, a, b]);
    assert_eq!(failure.kind(), &sim::Failure::Root(reason.clone()));
    println!("split after the first sync {reason}");

    type Saved = Failure<Input, sim::Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&failure.encode()?)?;
    saved.replay_for("split", input, split, sim::Runtime::state)?;
    println!(
        "replayed {} decisions and matched the observations",
        saved.trace().len()
    );
    Ok(())
}
