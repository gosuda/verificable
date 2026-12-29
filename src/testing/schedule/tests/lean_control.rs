//! Keep the original Rust fixture independent of the Lean adapter. Compare
//! every enabled set and intermediate state, including the failed last step.
use super::*;
use serde_json::{Value, json};
use std::process::Command;

fn operation(op: Op) -> &'static str {
    match op {
        Critical => "critical",
        Load => "load",
        Store => "store",
        CompareExchange => "cas",
    }
}

fn name((buyer, op): (usize, Op)) -> String {
    format!("{}.{}", ["A", "B"][buyer], operation(op))
}

fn check_state(s: &Refunds, snapshot: &str) {
    let mut pc = ["done"; 2];
    for (buyer, op) in s.runnable().unwrap_or_default() {
        pc[buyer] = operation(op);
    }
    let client = |i: usize| json!({"pc": pc[i], "read": s.read[i], "approved": s.result[i]});
    let successes = s.result.iter().filter(|r| **r == Some(true)).count() as u64;
    assert_eq!(
        serde_json::from_str::<Value>(snapshot).unwrap(),
        json!({"A": client(A), "B": client(B), "balance": s.balance,
            "retries": s.retries, "approved": successes * AMOUNT})
    );
}

fn lake(args: &[&str]) -> String {
    let out = Command::new("lake")
        .current_dir("examples/lean_schedule")
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
#[ignore = "requires the source checkout and Lean 4.36.0"]
fn lean_matches_each_refund_step() {
    lake(&["--wfail", "build"]);
    let source = std::fs::read("examples/lean_schedule/Refund.lean").unwrap();
    for (method, label) in [(LoadStore, "split"), (Cas, "cas"), (Mutex, "mutex")] {
        let args = [label, "10000", "7000", "7000"];
        let export = lake(&[
            "env",
            "lean",
            "--run",
            "Main.lean",
            label,
            "10000",
            "7000",
            "7000",
            "graph",
        ]);
        let graph = lean::Graph::from_export(&source, &serde_json::to_vec(&args).unwrap(), &export)
            .unwrap();
        let mut paths = graph.explore().unwrap().into_iter();
        let search = explore_with(
            || Refunds::new(method),
            |end, path| {
                let record = paths.next().unwrap();
                let mut control = Refunds::new(method);
                check_state(&control, &record.states()[0]);
                let mut decisions = Vec::new();
                for (i, decision) in path.trace.iter().enumerate() {
                    let expected = control.step(decision.chosen);
                    assert_eq!(
                        expected.is_err(),
                        i + 1 == path.trace.len() && record.failed()
                    );
                    check_state(&control, &record.states()[i + 1]);
                    let ready: Vec<_> = decision.runnable.iter().copied().map(name).collect();
                    decisions.push((ready, name(decision.chosen)));
                }
                assert_eq!(record.observations()[0], json!(decisions));
                assert_eq!(&control, end);
            },
        );
        assert!(search.exhaustive());
        assert!(paths.next().is_none());
    }
}
