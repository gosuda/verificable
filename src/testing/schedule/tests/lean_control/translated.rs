//! Differential tests of the compiled Rust fixtures. Each fixture has one
//! site per operation. A failed strong CAS in this particular loop returns
//! to a load. The comparison makes no claim about other Rust programs.
use super::*;
use crate::testing::threads::{
    self, Operation, Program, Step,
    tests::{CAS, MUTEX, STORE},
};
use std::collections::BTreeSet;

fn op(op: Operation) -> Op {
    match op {
        Operation::Lock => Critical,
        Operation::Load => Load,
        Operation::Store => Store,
        Operation::CompareExchange => CompareExchange,
    }
}

fn compare(program: &mut Program, path: &lean::Recording, b: u64) -> Result<usize, String> {
    let id = |label: &str| {
        let (buyer, action) = label.split_once('.').unwrap();
        let thread = ["A", "B"].iter().position(|&s| s == buyer).unwrap();
        let site = program
            .sites
            .iter()
            .position(|s| operation(op(s.operation)) == action)
            .unwrap();
        Step { thread, site }
    };
    let decisions: Vec<(Vec<String>, String)> =
        serde_json::from_value(path.observations()[0].take()).unwrap();
    let trace: Vec<_> = decisions
        .iter()
        .map(|(ready, chosen)| Decision {
            runnable: ready.iter().map(|s| id(s)).collect(),
            chosen: id(chosen),
        })
        .collect();
    assert_eq!(path.states().len(), trace.len() + 1);
    // The full replay checks every runnable set, including forced choices.
    let end = program.replay(&trace).unwrap();
    assert_eq!(end.run.outcome, Outcome::Complete, "{trace:?}");
    assert_eq!(end.run.trace, trace);
    let mut retries = 0;
    let mut read = [None; 2];
    for (i, snapshot) in path.states().iter().enumerate() {
        // Stop at each prefix, so even a transient difference is observable.
        let prefix;
        let rust = if i == trace.len() {
            &end
        } else {
            prefix = program.replay(&trace[..i]).unwrap();
            assert_eq!(prefix.run.outcome, Outcome::Diverged(Mismatch::Truncated));
            assert_eq!(prefix.run.trace, trace[..i]);
            &prefix
        };
        if i > 0 {
            let Step { thread, site } = rust.run.trace[i - 1].chosen;
            match program.sites[site].operation {
                Operation::Load if rust.returns[thread].is_none() => {
                    read[thread] = Some(rust.value)
                }
                Operation::CompareExchange if rust.returns[thread].is_none() => {
                    retries += 1;
                    read[thread] = None;
                }
                _ => {}
            }
        }
        let buyer = |thread: usize| {
            let pc = end
                .run
                .trace
                .get(i)
                .and_then(|d| d.runnable.iter().find(|id| id.thread == thread))
                .map_or("done", |id| operation(op(program.sites[id.site].operation)));
            json!({"pc": pc, "read": read[thread], "approved": rust.returns[thread]})
        };
        let approved: u64 = [AMOUNT, b]
            .into_iter()
            .zip(&rust.returns)
            .filter_map(|(n, &paid)| (paid == Some(true)).then_some(n))
            .sum();
        let actual = json!({"A": buyer(A), "B": buyer(B), "balance": rust.value,
                            "approved": approved, "retries": retries});
        if actual != serde_json::from_str::<Value>(snapshot).unwrap() {
            return Err(format!(
                "{:?} at {i}: Rust {actual}, Lean {snapshot}",
                path.choices()
            ));
        }
        if i == trace.len() {
            assert_eq!(path.failed(), rust.value + approved != 10_000);
        }
    }
    Ok(retries)
}

#[test]
#[ignore = "requires Lean 4.36.0 and rustc"]
fn transformed_rust_matches_every_lean_path() {
    let (start, end) = CAS.rsplit_once("7_000").unwrap();
    let retry = format!("{start}3_000{end}");
    for (label, source, b, count, failures, retries) in [
        ("mutex", MUTEX, AMOUNT, 2, 0, 0),
        ("split", STORE, AMOUNT, 6, 4, 0),
        ("cas", CAS, AMOUNT, 6, 0, 4),
        ("cas", &retry, 3_000, 6, 0, 4),
    ] {
        let mut program = threads::compile(source).unwrap();
        let rust = program.explore().unwrap();
        assert!(rust.exhaustive);
        assert_eq!(rust.paths, count);
        let paths = refund_paths(label, b);
        assert_eq!(paths.len(), count);
        assert_eq!(paths.iter().filter(|p| p.failed()).count(), failures);
        let mut seen = BTreeSet::new();
        let mut retried = 0;
        for path in &paths {
            assert!(seen.insert(path.choices()));
            retried += compare(&mut program, path, b).unwrap();
        }
        assert_eq!(retried, retries);
        if b == 3_000 {
            assert!(seen.contains(&vec![
                "A.load", "B.load", "A.cas", "B.cas", "B.load", "B.cas"
            ]));
            assert_eq!(rust.examples.len(), 1);
            assert_eq!(rust.examples[0].returns, [Some(true); 2]);
            assert_eq!(rust.examples[0].value, 0);
        }
    }
}

#[test]
#[ignore = "requires Lean 4.36.0 and rustc"]
fn wrong_buyer_is_detected_even_when_totals_match() {
    let swapped = MUTEX.replace("true", "!true").replace("false", "!false");
    let mut program = threads::compile(&swapped).unwrap();
    let report = program.explore().unwrap();
    assert!(report.exhaustive && report.paths == 2);
    for e in report.examples {
        assert_eq!(e.value, 3_000);
        assert!(e.returns.contains(&Some(true)) && e.returns.contains(&Some(false)));
    }
    for path in refund_paths("mutex", AMOUNT) {
        assert!(compare(&mut program, &path, AMOUNT).is_err());
    }
}
