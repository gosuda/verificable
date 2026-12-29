//! A raw Rust trace binds only choices and runnable sets. Save the input,
//! actual observations and result too. The checksum detects accidental edits
//! and changed fixtures. Replay uses no generator, sampling or fresh seed.
use super::*;
use sha2::{Digest, Sha256};
use verificable::testing::{schedule::Decision, threads::Step};

pub fn check_network(plan: Plan<'_>, saved: &Value) -> Result<()> {
    if saved["input"] != json!(plan.input)
        || saved["seed"] != plan.seed
        || saved["step_limit"] != plan.limits.steps
        || saved["model"] != "idempotent"
        || saved["outcome"] != "complete"
    {
        return Err("network input, seed, budget, model or verdict mismatch".into());
    }
    network::replay(*plan.input, saved)
}

type Trace = Vec<(Vec<[usize; 2]>, [usize; 2])>;

pub fn capture(rust: &threads::Execution, path: &lean::Recording) -> Value {
    let id = |step: &Step| [step.thread, step.site];
    let trace: Trace = rust
        .run
        .trace
        .iter()
        .map(|d| (d.runnable.iter().map(id).collect(), id(&d.chosen)))
        .collect();
    let states: Vec<_> = rust.states.iter().map(|s| (s.value, &s.returns)).collect();
    json!({"trace": trace, "states": states, "choices": path.choices(),
           "failed":path.failed(), "lean": path.encode()})
}

pub fn envelope(records: Value) -> Value {
    let bytes = serde_json::to_vec(&(SUBJECTS, include_str!("network.rs"), &records)).unwrap();
    let digest = Sha256::digest(bytes);
    json!({"format":"refund_schedule/1", "seed":0, "records": records,
        "limits":{"paths":LIMITS.paths,"samples":LIMITS.samples,"steps":LIMITS.steps},
        "sha256":digest.as_slice()})
}

fn replay_one(programs: &mut [Program], plan: Plan<'_>, saved: &Value) -> Result<()> {
    let &(f, a, b) = plan.input;
    if saved["input"] != json!(plan.input) || saved["seed"] != plan.seed {
        return Err("changed input or seed".into());
    }
    check_network(plan, &saved["network"])?;
    for ((name, _), program) in SUBJECTS.into_iter().zip(programs) {
        let entry = &saved[name];
        let trace: Trace = serde_json::from_value(entry["trace"].clone())?;
        if trace.is_empty() || trace.len() > plan.limits.steps {
            return Err("invalid trace length".into());
        }
        let id = |[thread, site]: [usize; 2]| Step { thread, site };
        let choices: Vec<_> = trace
            .into_iter()
            .map(|(ready, chosen)| Decision {
                runnable: ready.into_iter().map(id).collect(),
                chosen: id(chosen),
            })
            .collect();
        let rust = program.replay_input(&rust_input(*plan.input), &choices)?;
        let path = batch::replay(
            (name, f, a, b),
            entry["lean"].as_str().ok_or("missing Lean path")?,
        )?;
        let retries = compare::check(program, &rust, &path, *plan.input)?;
        if capture(&rust, &path) != *entry
            || path.failed() != (name == "split")
            || (name == "cas" && retries != 1)
        {
            return Err(format!("changed {name} observations or unexpected outcome").into());
        }
    }
    Ok(())
}

pub fn replay(programs: &mut [Program], data: &Value) -> Result<()> {
    let records = &data["records"];
    if envelope(records.clone()) != *data {
        return Err("changed format, budget, source or recording".into());
    }
    let original: Input = serde_json::from_value(records["original"]["input"].clone())?;
    let index = records["index"].as_u64().ok_or("missing input index")?;
    if index >= Config::default().cases as u64 || !overcommitted(original) {
        return Err("invalid generated counterexample".into());
    }
    let check = |input, seed| Plan {
        input,
        seed,
        limits: LIMITS,
    };
    replay_one(programs, check(&FIXED[0], 0), &records["fixed"])?;
    replay_one(programs, check(&FIXED[1], 1), &records["exact"])?;
    replay_one(programs, check(&original, index), &records["original"])?;
    if let Some(smaller) = reductions(original).last() {
        replay_one(programs, check(smaller, index), &records["shrunk"])?;
    } else if !records["shrunk"].is_null() {
        return Err("unexpected reduced counterexample".into());
    }
    describe(records)
}

pub fn describe(records: &Value) -> Result<()> {
    let fixed = &records["fixed"]["split"];
    let exact = &records["exact"]["cas"];
    let last = |p: &Value| {
        p["states"]
            .as_array()
            .and_then(|s| s.last())
            .cloned()
            .unwrap_or_default()
    };
    if fixed["failed"] != true
        || last(fixed) != json!([3000, [true, true]])
        || fixed["choices"] != json!(["A.load", "B.load", "A.store", "B.store"])
        || last(exact) != json!([0, [true, true]])
        || exact["choices"] != json!(["A.load", "B.load", "A.cas", "B.cas", "B.load", "B.cas"])
    {
        return Err("expected split failure or successful CAS retry missing".into());
    }
    let lean: Value = serde_json::from_str(fixed["lean"].as_str().ok_or("missing split path")?)?;
    let end = lean[1][1]
        .as_array()
        .and_then(|s| s.last())
        .and_then(Value::as_str)
        .ok_or("missing snapshot")?;
    println!(
        "Expected split failure: {} approved={} balance=3000 returns=[true,true]",
        fixed["choices"],
        batch::approved(end)?
    );
    println!(
        "CAS retry: {} balance=0 returns=[true,true]",
        exact["choices"]
    );
    println!(
        "Generated split failure: original={} shrunk={}",
        records["original"]["input"], records["shrunk"]["input"]
    );
    Ok(())
}
