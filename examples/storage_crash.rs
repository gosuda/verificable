// cargo run --locked --features tokio --example storage_crash
//
// One local ledger, one request. Each payout and receipt occupies its own
// three-byte block. A surviving payout is already a credit, even without a
// receipt. A retry may finish that receipt, but must never credit twice.
// There is no payment at an external bank in this model.
use std::num::NonZeroUsize;
use verificable::testing::{
    cases::{Cases, Failure, Status},
    fault::Plan,
    sim,
    storage::{Crash, Log},
};

const ID: u8 = 7;
const PAYOUT: [u8; 3] = [b'P', ID, 100];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Recovery {
    AnyReceipt,
    Complete,
}

fn checksum(block: &[u8]) -> u8 {
    block.iter().fold(0, |sum, byte| sum ^ byte)
}

fn received(bytes: &[u8], recovery: Recovery) -> bool {
    let mut blocks = bytes.rchunks_exact(3);
    let Some(receipt) = blocks.next() else {
        return false;
    };
    receipt[..2] == [b'R', ID]
        && (recovery == Recovery::AnyReceipt
            || blocks
                .next()
                .is_some_and(|payout| payout[..2] == [b'P', ID] && checksum(payout) == receipt[2]))
}

async fn refund(mut crashes: u8, recovery: Recovery) -> Result<(), String> {
    let mut faults = Plan::new().sim_injector().unwrap();
    let mut log = Log::default();
    let receipt = [b'R', ID, checksum(&PAYOUT)];
    while !received(log.durable(), recovery) {
        // Complete a trailing payout in place. After an orphan receipt,
        // append a new pair and leave the abandoned blocks untouched.
        if !log.durable().ends_with(&PAYOUT) {
            assert_eq!(log.append(&mut faults, "payout", &PAYOUT).unwrap(), 3);
        }
        assert_eq!(log.append(&mut faults, "receipt", &receipt).unwrap(), 3);
        if crashes == 0 {
            log.sync(&mut faults, "commit").unwrap();
            break;
        }
        let crash = Crash::Blocks(NonZeroUsize::new(3).unwrap());
        log = Log::restart(log.crash_with(crash).await);
        crashes -= 1;
    }
    faults.finish().unwrap();

    // The caller counts every credit, independently of the deduplication rule.
    let bytes = log.durable();
    sim::observe(format!("reply id={ID} ledger={bytes:?}"));
    let credits: Vec<_> = bytes.chunks(3).filter(|block| block[0] == b'P').collect();
    if credits != [PAYOUT] || !bytes.ends_with(&receipt) {
        return Err(format!("expected one 100 cent payout, found {credits:?}"));
    }
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    for crashes in 0..=2 {
        for recovery in [Recovery::AnyReceipt, Recovery::Complete] {
            let start = |&n: &u8| sim::Runtime::new(refund(n, recovery));
            let report = Cases::fixed([crashes]).check("refund-v1", start, sim::Runtime::state);
            println!(
                "{recovery:?} crashes={crashes} paths={} failures={} status={:?}",
                report.paths, report.failures, report.status
            );
            if crashes == 0 || recovery == Recovery::Complete {
                assert_eq!(report.status, Status::Passed);
                continue;
            }
            assert_eq!(report.status, Status::Failed);
            type Saved = Failure<u8, sim::Step, sim::Failure, sim::State>;
            let saved = Saved::decode(&report.first_failure.unwrap().encode()?)?;
            assert_eq!(
                saved.kind(),
                &sim::Failure::Root("expected one 100 cent payout, found []".into())
            );
            saved.replay_for("refund-v1", &crashes, start, sim::Runtime::state)?;
            println!(
                "replayed {} decisions with a receipt and no payout",
                saved.trace().len()
            );
        }
    }
    Ok(())
}
