//! Differential tests of the compiled Rust fixtures. A failed strong CAS in
//! this particular loop returns to a load. The checks infer saved reads and
//! retries from these operations, not from arbitrary Rust locals.
use super::*;
use crate::testing::threads::{
    self, Execution, Exploration, Operation, Plan, Program, Step,
    tests::{CAS, MUTEX, STORE},
};
use std::collections::BTreeSet;

fn explore(program: &mut Program, amounts: &[u64]) -> Vec<Exploration> {
    let plans: Vec<_> = amounts
        .iter()
        .map(|&b| {
            let mut input = program.original_input().clone();
            input.amounts[B] = b;
            Plan {
                input,
                seed: 0,
                limits: Limits::default(),
            }
        })
        .collect();
    program.explore_batch(&plans).unwrap()
}

fn compare(
    program: &Program,
    rust: &Execution,
    path: &lean::Recording,
    b: u64,
) -> Result<usize, String> {
    assert_eq!(rust.run.outcome, Outcome::Complete);
    let op = |id: Step| match program.sites[id.site].operation {
        Operation::Lock => Critical,
        Operation::Load => Load,
        Operation::Store => Store,
        Operation::CompareExchange => CompareExchange,
    };
    let label = |&id: &Step| name((id.thread, op(id)));
    let trace = &rust.run.trace;
    let decisions: Vec<_> = trace
        .iter()
        .map(|d| {
            (
                d.runnable.iter().map(label).collect::<Vec<_>>(),
                label(&d.chosen),
            )
        })
        .collect();
    assert_eq!(json!(decisions), path.observations()[0]);
    assert_eq!(path.states().len(), rust.states.len());
    let mut retries = 0;
    let mut read = [None; 2];
    for (i, (state, snapshot)) in rust.states.iter().zip(path.states()).enumerate() {
        if i > 0 {
            let id = trace[i - 1].chosen;
            match op(id) {
                Load if state.returns[id.thread].is_none() => read[id.thread] = Some(state.value),
                CompareExchange if state.returns[id.thread].is_none() => {
                    retries += 1;
                    read[id.thread] = None;
                }
                _ => {}
            }
        }
        let buyer = |thread: usize| {
            let pc = trace
                .get(i)
                .and_then(|d| d.runnable.iter().find(|id| id.thread == thread))
                .map_or("done", |id| operation(op(*id)));
            json!({"pc": pc, "read": read[thread], "approved": state.returns[thread]})
        };
        let approved: u64 = [AMOUNT, b]
            .into_iter()
            .zip(&state.returns)
            .filter_map(|(n, &paid)| (paid == Some(true)).then_some(n))
            .sum();
        let actual = json!({"A": buyer(A), "B": buyer(B), "balance": state.value,
                            "approved": approved, "retries": retries});
        if actual != serde_json::from_str::<Value>(snapshot).unwrap() {
            return Err(format!(
                "{:?} at {i}: Rust {actual}, Lean {snapshot}",
                path.choices()
            ));
        }
        if i == trace.len() {
            assert_eq!(path.failed(), state.value + approved != 10_000);
        }
    }
    Ok(retries)
}

#[test]
#[ignore = "requires Lean 4.36.0 and rustc"]
fn transformed_rust_matches_every_lean_path() {
    for (label, source, count, failures, retries) in [
        ("mutex", MUTEX, 2, 0, 0),
        ("split", STORE, 6, 4, 0),
        ("cas", CAS, 6, 0, 4),
    ] {
        let mut program = threads::compile(source).unwrap();
        let amounts: &[u64] = if label == "cas" {
            &[AMOUNT, 3_000]
        } else {
            &[AMOUNT]
        };
        for rust in explore(&mut program, amounts) {
            assert!(rust.exhaustive());
            assert_eq!(rust.paths, count);
            let b = rust.plan.input.amounts[B];
            let paths = refund_paths(label, b);
            assert_eq!(paths.len(), count);
            assert_eq!(paths.iter().filter(|p| p.failed()).count(), failures);
            let mut seen = BTreeSet::new();
            let mut retried = 0;
            for (run, path) in rust.executions.iter().zip(&paths) {
                assert!(seen.insert(path.choices()));
                retried += compare(&program, run, path, b).unwrap();
            }
            assert_eq!(retried, retries);
            if b == 3_000 {
                assert!(seen.contains(&vec![
                    "A.load", "B.load", "A.cas", "B.cas", "B.load", "B.cas"
                ]));
                for execution in rust.executions {
                    let last = execution.states.last().unwrap();
                    assert_eq!(last.returns, [Some(true); 2]);
                    assert_eq!(last.value, 0);
                }
            }
        }
    }
}

#[test]
#[ignore = "requires Lean 4.36.0 and rustc"]
fn wrong_buyer_is_detected_even_when_totals_match() {
    let swapped = MUTEX.replace("true", "!true").replace("false", "!false");
    let mut program = threads::compile(&swapped).unwrap();
    let report = explore(&mut program, &[AMOUNT]).pop().unwrap();
    assert!(report.exhaustive() && report.paths == 2);
    let paths = refund_paths("mutex", AMOUNT);
    assert_eq!(paths.len(), report.paths);
    for (rust, path) in report.executions.iter().zip(paths) {
        let last = rust.states.last().unwrap();
        assert_eq!(last.value, 3_000);
        assert!(last.returns.contains(&Some(true)) && last.returns.contains(&Some(false)));
        assert!(compare(&program, rust, &path, AMOUNT).is_err());
    }
}
