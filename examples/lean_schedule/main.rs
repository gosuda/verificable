//! Compare all schedules with fresh evaluation of the selected actions in Lean.
//! Run `cargo run --locked --quiet --example lean_schedule` in this checkout.
//! Append `-- record FILE` to save the first failure to a new file, `-- replay FILE`
//! to inspect its states, or `-- cas 10000 7000 3000` to try different amounts.
//! "Rust + Lean replays" compares a Rust traversal of the exported table
//! with direct execution of the chosen actions in Lean. Run
//! `bash examples/lean_schedule/check.sh` to also replay every path on the
//! transformed Rust fixtures and check the proofs. The fixtures use two
//! scoped calls, SeqCst atomics or one lock, and amounts that fit in u64.
//! The CAS fixture reloads after failure. The checks infer retries from
//! that control flow and compare approvals and balances at every prefix.
//!
//! The theorems cover the Lean model for two buyers and natural amounts. They
//! assume one atomic CAS or critical section and make no progress claim.
//! The Lean compiler, transport, scheduler, original Rust, automatic translation,
//! hardware memory model and network behavior are outside the proofs.
use serde_json::Value;
use std::{env, error::Error, fs, io::Write, path::Path, process::Command};
use verificable::testing::schedule::lean::{Graph, Recording};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/lean_schedule");

fn lake(args: &[&str]) -> Result<String> {
    let out = Command::new("lake").current_dir(DIR).args(args).output()?;
    if !out.status.success() {
        return Err(format!(
            "lake {args:?} failed\n{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        )
        .into());
    }
    Ok(String::from_utf8(out.stdout)?)
}

// Read from disk, even when the same Rust binary is used for a later replay.
fn sources() -> Result<Vec<u8>> {
    let files = [
        "../../lean/Schedule.lean",
        "Refund.lean",
        "Main.lean",
        "lean-toolchain",
        "lakefile.toml",
        "lake-manifest.json",
    ];
    let text = files
        .map(|f| fs::read_to_string(Path::new(DIR).join(f)))
        .into_iter()
        .collect::<std::io::Result<Vec<_>>>()?;
    Ok(serde_json::to_vec(&text)?)
}

fn check(source: &[u8], input: [&str; 4], saved: Option<&str>) -> Result<Vec<Recording>> {
    let evaluate = |request: &str| {
        lake(&[
            "env",
            "lean",
            "-DwarningAsError=true",
            "--run",
            "Main.lean",
            input[0],
            input[1],
            input[2],
            input[3],
            request,
        ])
    };
    let graph = Graph::from_export(source, &serde_json::to_vec(&input)?, &evaluate("graph")?)?;
    let paths = if let Some(record) = saved {
        vec![graph.replay(record)?]
    } else {
        graph.explore()?
    };
    let choices: Vec<_> = paths.iter().map(Recording::choices).collect();
    let direct: Vec<Value> = serde_json::from_str(&evaluate(&serde_json::to_string(&choices)?)?)?;
    if direct
        != paths
            .iter()
            .map(Recording::observations)
            .collect::<Vec<_>>()
    {
        return Err("direct Lean replay disagreed with the scheduler".into());
    }
    if source != sources()? {
        return Err("model changed during execution".into());
    }
    for path in &paths {
        if graph.replay(&path.encode())? != *path {
            return Err("recording did not round-trip".into());
        }
        let end: Value = serde_json::from_str(path.states().last().ok_or("missing final state")?)?;
        let paid = match (
            end["A"]["approved"].as_bool(),
            end["B"]["approved"].as_bool(),
        ) {
            (Some(true), Some(true)) => "A+B",
            (Some(true), Some(false)) => "A",
            (Some(false), Some(true)) => "B",
            (Some(false), Some(false)) => "-",
            _ => return Err("unfinished buyer".into()),
        };
        let number = |key: &str| {
            end[key]
                .as_u64()
                .ok_or("amount exceeds the table display range")
        };
        println!(
            "{:<6} {:<38} {:<4} {:>6} {:>7} {:>5}  {}",
            input[0],
            path.choices().join(" "),
            paid,
            number("approved")?,
            number("balance")?,
            number("retries")?,
            if path.failed() { "FAIL" } else { "ok" }
        );
    }
    println!(
        "{} paths={} failures={} Rust + Lean replays={}\n",
        input[0],
        paths.len(),
        paths.iter().filter(|p| p.failed()).count(),
        direct.len()
    );
    Ok(paths)
}

fn show_steps(path: &Recording) -> Result<()> {
    println!(
        "{:<10} {:<28} {:<28} balance",
        "step", "A next / read / approved", "B next / read / approved"
    );
    let steps = std::iter::once("start").chain(path.choices());
    for (step, state) in steps.zip(path.states()) {
        let state: Value = serde_json::from_str(state)?;
        let buyer = |id: &str| {
            let b = &state[id];
            format!(
                "{} / {} / {}",
                b["pc"].as_str().unwrap_or("?"),
                b["read"],
                b["approved"]
            )
        };
        println!(
            "{step:<10} {:<28} {:<28} {}",
            buyer("A"),
            buyer("B"),
            state["balance"]
        );
    }
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let source = sources()?;
    lake(&["--rehash", "--wfail", "build"])?;
    let split = ["split", "10000", "7000", "7000"];
    let (funds, a, b) = match args.as_slice() {
        [_, funds, a, b] => (funds.as_str(), a.as_str(), b.as_str()),
        _ => (split[1], split[2], split[3]),
    };
    println!("Seller balance {funds} KRW    Refunds A={a} B={b}\n");
    println!(
        "{:<6} {:<38} {:<4} {:>6} {:>7} {:>5}",
        "Method", "Schedule", "Paid", "Total", "Balance", "Retry"
    );
    match args.as_slice() {
        [] => {
            for (method, count, failures) in [("split", 6, 4), ("cas", 6, 0), ("mutex", 2, 0)] {
                let paths = check(&source, [method, funds, a, b], None)?;
                if paths.len() != count || paths.iter().filter(|p| p.failed()).count() != failures {
                    return Err(format!("unexpected {method} results").into());
                }
            }
        }
        [op, file] if op == "record" => {
            let paths = check(&source, split, None)?;
            let first = paths
                .iter()
                .find(|p| p.failed())
                .ok_or("expected a counterexample")?;
            fs::File::create_new(file)?.write_all(first.encode().as_bytes())?;
            println!("Saved {} to {file}", first.choices().join(" "));
        }
        [op, file] if op == "replay" => {
            let paths = check(&source, split, Some(&fs::read_to_string(file)?))?;
            show_steps(&paths[0])?;
        }
        [method, funds, a, b] => {
            check(&source, [method, funds, a, b], None)?;
        }
        _ => {
            return Err(
                "expected no arguments, record FILE, replay FILE or METHOD FUNDS A B".into(),
            );
        }
    }
    Ok(())
}
