use verificable::testing::{
    fault::{self, Action, Error, Injector, Plan},
    scenario::{Outcome, Step, Stop, minimize},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Balance,
    Refund(u64, u16),
    Retry(u64, u16),
}

use Op::*;

#[derive(Debug, PartialEq, Eq)]
struct PaidTwice(u64);

#[derive(Debug, PartialEq, Eq)]
struct Recording {
    input: Vec<Step<Op>>,
    balances: Vec<u32>,
    calls: Vec<fault::Event>,
}

fn fresh() -> Injector {
    Plan::new()
        .on("save", 1, Action::LoseResponse)
        .injector()
        .unwrap()
}

fn run(
    mut faults: Injector,
    input: &[Step<Op>],
    deduplicate: bool,
) -> Outcome<PaidTwice, Recording> {
    let mut paid = 0;
    let mut balances = Vec::new();
    let mut original = None;
    for step in input {
        match step.operation {
            Balance => {}
            Refund(id, amount) => {
                if original.is_some() {
                    return Outcome::Rejected;
                }
                original = Some((step.id, id, amount));
                let result = faults.call("save", || {
                    paid += u32::from(amount);
                    Ok::<_, ()>(())
                });
                if result != Err(Error::ResponseLost) {
                    return Outcome::Incomplete("expected a lost response".into());
                }
            }
            Retry(id, amount) => {
                let [prior] = step.requires[..] else {
                    return Outcome::Rejected;
                };
                if original != Some((prior, id, amount)) {
                    return Outcome::Rejected;
                }
                let result = faults.call("save", || {
                    if !deduplicate {
                        paid += u32::from(amount);
                    }
                    Ok::<_, ()>(())
                });
                if result.is_err() {
                    return Outcome::Incomplete("retry failed".into());
                }
            }
        }
        balances.push(paid);
    }
    let Some((_, id, amount)) = original else {
        return Outcome::Rejected;
    };
    if let Err(error) = faults.finish() {
        return Outcome::Incomplete(error.to_string());
    }
    if paid == u32::from(amount) {
        return Outcome::Passed;
    }
    Outcome::Failed {
        kind: PaidTwice(id),
        recording: Recording {
            input: input.to_vec(),
            balances,
            calls: faults.trace().to_vec(),
        },
    }
}

#[test]
fn the_lost_refund_and_its_retry_keep_the_same_request_and_amount() {
    let input = [
        Step::new(11, Balance),
        Step::new(12, Refund(7, 100)),
        Step::new(13, Balance),
        Step::new(14, Balance),
        Step::new(15, Retry(7, 100)).requires(12),
        Step::new(16, Balance),
    ];
    let report = minimize(
        &input,
        PaidTwice(7),
        100,
        fresh,
        |faults, steps| run(faults, steps, false),
        |faults, steps, saved| match run(faults, steps, false) {
            Outcome::Failed { kind, recording } if recording == *saved => Ok(kind),
            _ => Err("refund execution changed".into()),
        },
    )
    .unwrap();
    assert_eq!(report.stop, Stop::LocalMinimum);
    assert_eq!((report.original_len, report.reduced_len()), (6, 2));
    println!(
        "refund original={} reduced={} attempts={} accepted={} replays={} stop={:?}",
        report.original_len,
        report.reduced_len(),
        report.attempts,
        report.accepted,
        report.replays,
        report.stop
    );
    assert_eq!(report.reduced, [input[1].clone(), input[4].clone()]);
    assert_eq!(report.recording.balances, [100, 200]);
    assert_eq!(
        report.recording.calls[0].outcome,
        fault::Outcome::ResponseLost
    );
    assert_eq!(report.recording.calls[1].outcome, fault::Outcome::Returned);
    assert_eq!(run(fresh(), &report.reduced, true), Outcome::Passed);
    assert_eq!(run(fresh(), &report.reduced[1..], false), Outcome::Rejected);
    for changed in [Retry(8, 100), Retry(7, 200)] {
        let mut wrong = report.reduced.clone();
        wrong[1].operation = changed;
        assert_eq!(run(fresh(), &wrong, false), Outcome::Rejected);
    }
}
