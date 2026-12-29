//! These fixtures have one site per operation and at most one saved read
//! per buyer. Only a failed strong CAS continues to another load. Infer
//! this local state from the decisions and actual returns at each prefix.
use super::{
    Outcome,
    lean::Recording,
    threads::{Execution, Operation, Program, Step},
};
use serde_json::{Value, json};

pub fn check(
    program: &Program,
    rust: &Execution,
    path: &Recording,
    (funds, a, b): (u64, u64, u64),
) -> Result<usize, Box<dyn std::error::Error>> {
    let trace = &rust.run.trace;
    let op = |id: &Step| match program.sites[id.site].operation {
        Operation::Lock => "critical",
        Operation::Load => "load",
        Operation::Store => "store",
        Operation::CompareExchange => "cas",
    };
    let label = |id: &Step| format!("{}.{}", ["A", "B"][id.thread], op(id));
    let decisions: Vec<_> = trace
        .iter()
        .map(|d| {
            (
                d.runnable.iter().map(label).collect::<Vec<_>>(),
                label(&d.chosen),
            )
        })
        .collect();
    if rust.run.outcome != Outcome::Complete
        || json!(decisions) != path.observations()[0]
        || path.states().len() != rust.states.len()
        || rust.states.len() != trace.len() + 1
    {
        return Err(format!("expected {:?}, got {:?}", path.choices(), rust.run).into());
    }
    let mut retries = 0;
    let mut read = [None; 2];
    for (i, (state, snapshot)) in rust.states.iter().zip(path.states()).enumerate() {
        if i > 0 {
            let id = &trace[i - 1].chosen;
            match op(id) {
                "load" if state.returns[id.thread].is_none() => read[id.thread] = Some(state.value),
                "cas" if state.returns[id.thread].is_none() => {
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
                .map_or("done", op);
            json!({"pc": pc, "read": read[thread], "approved": state.returns[thread]})
        };
        let total: u128 = [a, b]
            .into_iter()
            .zip(&state.returns)
            .filter_map(|(n, &paid)| (paid == Some(true)).then_some(u128::from(n)))
            .sum();
        let approved = u64::try_from(total).map_or_else(|_| json!(total.to_string()), Value::from);
        let actual = json!({"A": buyer(0), "B": buyer(1), "balance": state.value,
                            "approved": approved, "retries": retries});
        if actual != serde_json::from_str::<Value>(snapshot)? {
            return Err(format!(
                "{:?} at {i}: Rust {actual}, Lean {snapshot}",
                path.choices()
            )
            .into());
        }
        if i == trace.len() {
            if path.failed() != (u128::from(state.value) + total != u128::from(funds)) {
                return Err("different conservation verdicts".into());
            }
            if path.failed() && state.returns != [Some(true); 2] {
                return Err("expected the two approvals of a lost update".into());
            }
            // Conservation alone misses a refusal following a stale CAS.
            if u128::from(a) + u128::from(b) <= u128::from(funds)
                && state.returns != [Some(true); 2]
            {
                return Err("both requests fit but one was refused".into());
            }
        }
    }
    Ok(retries)
}
