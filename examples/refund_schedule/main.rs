//! Run `cargo run --locked --quiet --example refund_schedule` with rustc and
//! Lake available. Append `-- record FILE` or `-- replay FILE` for witnesses.
//! These are checks of two ready calls, SeqCst operations or one lock, and
//! a separate virtual network. OS timing and weak memory are outside scope.
//! The file keeps a path per subject and network for each witness, including
//! the original and reduced failures. Replay checks only those saved paths.
//! Run `cargo test --locked --example refund_schedule -- --include-ignored`
//! for the same run and replay checks, or `bash examples/lean_schedule/check.sh`
//! separately for the model proofs.
#[path = "../lean_schedule/batch.rs"]
mod batch;
mod compare;
mod network;
mod record;
#[cfg(test)]
mod tests;

use serde_json::{Value, json};
use std::{env, fs};
use verificable::testing::{
    cases::{self, Batch, Cases, Config, Generator},
    schedule::{Limits, Outcome, lean},
    threads::{self, Program},
};

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Input = (u64, u64, u64);
type Plan<'a> = cases::Plan<'a, Input>;
const FIXED: [Input; 3] = [(10_000, 7_000, 7_000), (10_000, 7_000, 3_000), (0, 0, 0)];
const LIMITS: Limits = Limits {
    paths: 8,
    samples: 2,
    steps: 32,
};
const SUBJECTS: [(&str, &str); 3] = [
    ("mutex", include_str!("mutex.rs")),
    ("cas", include_str!("cas.rs")),
    ("split", include_str!("split.rs")),
];

fn generate(g: &mut Generator) -> Input {
    let f = g.any::<u64>().max(2);
    match g.number(3) {
        0 => (f, g.any(), g.any()),
        1 => (f, f, 1 + g.number(f - 1)),
        2 => {
            let a = 1 + g.number(f - 2);
            (f, a, f - a)
        }
        _ => {
            let a = 1 + g.number(f - 1);
            (f, a, f - a + 1 + g.number(a - 1))
        }
    }
}

fn overcommitted((f, a, b): Input) -> bool {
    a <= f && b <= f && f - a < b
}

fn plans<'a>(batch: &'a Batch<'_, Input>) -> Result<Vec<Plan<'a>>> {
    let plans: Vec<_> = batch.plans().collect();
    if batch.exhausted
        || plans.is_empty()
        || plans.len() != batch.inputs().len()
        || plans.iter().any(|p| p.limits != LIMITS)
    {
        return Err("input generation or schedule budget exhausted".into());
    }
    Ok(plans)
}

fn rust_input((initial, a, b): Input) -> threads::Input {
    threads::Input {
        initial,
        amounts: vec![a, b],
    }
}

fn network_path(plan: Plan<'_>) -> Result<Value> {
    let result = network::explore(*plan.input, plan.seed, plan.limits)?;
    if result["exhaustive"] != true
        || result["paths"] != 5
        || result["failures"] != 0
        || result["samples"] != 0
        || result.get("interrupted") != Some(&Value::Null)
    {
        return Err(format!(
            "network {:?}: paths={}, samples={}, interrupted={}, outcome={}",
            plan.input,
            result["paths"],
            result["samples"],
            result["interrupted"],
            result["record"]["outcome"]
        )
        .into());
    }
    let saved = &result["record"];
    record::check_network(plan, saved)?;
    Ok(saved.clone())
}

// A failed split store loses the first write if it paid a positive amount.
// For each buyer there are two orders where both read before that buyer writes first.
fn expected(method: &str, (f, a, b): Input) -> (usize, usize) {
    if method == "mutex" {
        return (2, 0);
    }
    match (a <= f, b <= f) {
        (true, true) if method == "split" => (6, 2 * (usize::from(a > 0) + usize::from(b > 0))),
        (true, true) => (6, 0),
        (false, false) => (2, 0),
        _ => (3, 0),
    }
}

// Keep one witness per method, preferring a lost update or CAS retry.
fn compare_all(
    method: &str,
    program: &Program,
    input: Input,
    report: &threads::Exploration,
    paths: &[lean::Recording],
) -> Result<Value> {
    if !report.exhaustive() || report.samples != 0 || report.paths != paths.len() {
        return Err(format!(
            "{method} {input:?}: paths={}, Lean={}, samples={}, truncated={}, interrupted={:?}",
            report.paths,
            paths.len(),
            report.samples,
            report.truncated,
            report.interrupted().map(|p| &p.run.outcome)
        )
        .into());
    }
    let failures = paths.iter().filter(|p| p.failed()).count();
    if (report.paths, failures) != expected(method, input) {
        return Err(format!(
            "unexpected {method} {input:?}: {} paths, {failures} failures",
            report.paths
        )
        .into());
    }
    let mut selected = None;
    for (i, (rust, path)) in report.executions.iter().zip(paths).enumerate() {
        let retries = compare::check(program, rust, path, input)?;
        if path.failed() || retries > 0 {
            selected.get_or_insert(i);
        }
    }
    let selected = selected.unwrap_or(0);
    record::capture(&report.executions[selected], &paths[selected])
}

fn explore(programs: &mut [Program], plans: &[Plan<'_>]) -> Result<Vec<Value>> {
    let requests: Vec<_> = plans
        .iter()
        .map(|p| threads::Plan {
            input: rust_input(*p.input),
            seed: p.seed,
            limits: p.limits,
        })
        .collect();
    let mut records: Vec<_> = plans
        .iter()
        .map(|&p| Ok(json!({"input": p.input, "seed": p.seed, "network":network_path(p)?})))
        .collect::<Result<_>>()?;
    let inputs: Vec<_> = SUBJECTS
        .iter()
        .flat_map(|&(name, _)| {
            plans.iter().map(move |p| {
                let &(f, a, b) = p.input;
                (name, f, a, b)
            })
        })
        .collect();
    let mut lean = batch::explore(&inputs)?.into_iter();
    for ((method, _), program) in SUBJECTS.into_iter().zip(programs) {
        let reports = program.explore_batch(&requests)?;
        let mut count = 0;
        let mut failed = 0;
        for (i, p) in plans.iter().enumerate() {
            let paths = lean.next().ok_or("missing Lean input")?;
            let report = reports.get(i).ok_or("missing Rust input")?;
            records[i][method] = compare_all(method, program, *p.input, report, &paths)?;
            count += paths.len();
            let here = paths.iter().filter(|p| p.failed()).count();
            failed += here;
            if *p.input == FIXED[0] {
                println!(
                    "  {method} {:?}: paths={} failures={here}",
                    p.input,
                    paths.len()
                );
            }
        }
        println!("{method} Rust + Lean: paths={count} failures={failed}");
    }
    if lean.next().is_some() {
        return Err("unexpected trailing Lean input".into());
    }
    println!("idempotent network: paths={} failures=0", 5 * plans.len());
    Ok(records)
}

// Halve all amounts together. Test candidate triples on the same programs
// and retain the smallest observed double approval in this bounded chain.
fn reductions(mut input: Input) -> Vec<Input> {
    let mut out = Vec::new();
    for _ in 0..u64::BITS {
        let (f, a, b) = input;
        let next = (f.div_ceil(2), a.div_ceil(2), b.div_ceil(2));
        if next == input {
            break;
        }
        input = next;
        if overcommitted(input) {
            out.push(input);
        }
    }
    out
}

fn run(programs: &mut [Program]) -> Result<Value> {
    let config = Config {
        limits: LIMITS,
        ..Config::default()
    };
    let fixed = Cases::fixed(FIXED).with(config).prepare();
    let generated = Cases::generate(generate)
        .requires(|&(_, a, b)| a > 0 && b > 0)
        .with(config)
        .prepare();
    let fixed = plans(&fixed)?;
    let generated = plans(&generated)?;
    let full = generated
        .iter()
        .filter(|p| {
            let &(f, a, b) = p.input;
            f == a || f == b
        })
        .count();
    let exact = generated
        .iter()
        .filter(|p| {
            let &(f, a, b) = p.input;
            a.checked_add(b) == Some(f)
        })
        .count();
    let over = generated.iter().filter(|p| overcommitted(*p.input)).count();
    if full == 0 || exact == 0 || over == 0 {
        return Err("missing generated full, exact-sum or overcommitted requests".into());
    }
    println!(
        "seed=0 fixed={} generated={} (sampled inputs: full={full}, exact_sum={exact}, overcommitted={over})",
        fixed.len(),
        generated.len()
    );
    println!(
        "Per Rust or network model and input: DFS<={} samples<={} steps<={}. Lean checks every order.",
        LIMITS.paths, LIMITS.samples, LIMITS.steps
    );
    let plans: Vec<_> = fixed.into_iter().chain(generated).collect();
    let records = explore(programs, &plans)?;
    let (i, original) = plans
        .iter()
        .enumerate()
        .skip(FIXED.len())
        .find(|(_, p)| overcommitted(*p.input))
        .ok_or("missing counterexample")?;
    let candidates = reductions(*original.input);
    let smaller: Vec<_> = candidates
        .iter()
        .map(|input| Plan { input, ..*original })
        .collect();
    println!("rechecking {} smaller inputs", smaller.len());
    let shrunk = if smaller.is_empty() {
        None
    } else {
        explore(programs, &smaller)?.pop()
    };
    let witnesses = json!({"fixed": records[0], "exact": records[1], "original": records[i],
        "index":i-FIXED.len(), "shrunk":shrunk});
    record::describe(&witnesses)?;
    println!("All orders checked for the tested inputs. Schedule samples=0 interrupted=0.");
    Ok(record::envelope(witnesses))
}

fn compile() -> Result<Vec<Program>> {
    SUBJECTS
        .iter()
        .map(|(_, source)| Ok(threads::compile(source)?))
        .collect()
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let mut programs = compile()?;
    match args.as_slice() {
        [] => {
            run(&mut programs)?;
        }
        [mode, file] if mode == "record" => {
            let data = run(&mut programs)?;
            serde_json::to_writer_pretty(fs::File::create_new(file)?, &data)?;
            println!("Saved representative paths to {file}");
        }
        [mode, file] if mode == "replay" => {
            record::replay(&mut programs, &serde_json::from_slice(&fs::read(file)?)?)?;
            println!("Replayed the saved paths, including the expected split failures.");
        }
        _ => return Err("usage: refund_schedule [record FILE | replay FILE]".into()),
    }
    Ok(())
}
