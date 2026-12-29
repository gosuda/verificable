//! Compare all schedules with fresh evaluation of the selected actions in Lean.
//! Run `cargo run --locked --quiet --example lean_schedule` in this checkout.
//! Append `-- record FILE` to save the first failure to a new file, `-- replay FILE`
//! to inspect its states, or `-- cas 10000 7000 3000` to try different amounts.
//! "Rust + Lean replays" compares a Rust traversal of the exported table
//! with direct execution of the chosen actions in Lean. Run
//! `bash examples/lean_schedule/check.sh` to compare independent searches
//! of transformed Rust and Lean, then check the proofs. The fixtures use two
//! scoped calls, SeqCst atomics or one lock, and amounts that fit in u64.
//! The CAS fixture reloads after failure. The checks infer retries from
//! that control flow and compare approvals and balances at every prefix.
//!
//! The theorems cover the Lean model for two buyers and natural amounts. They
//! assume one atomic CAS or critical section and make no progress claim.
//! The Lean compiler, transport, scheduler, original Rust, automatic translation,
//! hardware memory model and network behavior are outside the proofs.
mod batch;
#[cfg(test)]
mod properties;

use serde_json::Value;
use std::{
    env,
    error::Error,
    fs,
    io::{self, Write},
};
use verificable::testing::schedule::lean::Recording;

type Result<T> = std::result::Result<T, Box<dyn Error>>;

fn show_paths(method: &str, paths: &[Recording]) -> Result<()> {
    for path in paths {
        let last = path.states().last().ok_or("missing final state")?;
        let end: Value = serde_json::from_str(last)?;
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
            method,
            path.choices().join(" "),
            paid,
            batch::approved(last)?,
            number("balance")?,
            number("retries")?,
            if path.failed() { "FAIL" } else { "ok" }
        );
    }
    println!(
        "{} paths={} failures={} Rust + Lean replays={}\n",
        method,
        paths.len(),
        paths.iter().filter(|p| p.failed()).count(),
        paths.len()
    );
    Ok(())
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

fn from_stdin() -> Result<()> {
    let inputs: Vec<(String, u64, u64, u64)> = serde_json::from_reader(io::stdin().lock())?;
    let cases: Vec<_> = inputs
        .iter()
        .map(|(m, n, a, b)| (m.as_str(), *n, *a, *b))
        .collect();
    let paths = batch::explore(&cases)?;
    let rows: Vec<Vec<_>> = paths
        .iter()
        .map(|group| group.iter().map(Recording::encode).collect())
        .collect();
    serde_json::to_writer(io::stdout().lock(), &rows)?;
    println!();
    Ok(())
}

fn main() -> Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    if args == ["batch"] {
        return from_stdin();
    }
    let (funds, a, b) = match args.as_slice() {
        [_, funds, a, b] => (funds.parse()?, a.parse()?, b.parse()?),
        _ => (10000, 7000, 7000),
    };
    let split = ("split", funds, a, b);
    println!("Seller balance {funds} KRW    Refunds A={a} B={b}\n");
    println!(
        "{:<6} {:<38} {:<4} {:>6} {:>7} {:>5}",
        "Method", "Schedule", "Paid", "Total", "Balance", "Retry"
    );
    match args.as_slice() {
        [] => {
            let inputs = [split, ("cas", funds, a, b), ("mutex", funds, a, b)];
            let paths = batch::explore(&inputs)?;
            for ((method, count, failures), group) in
                [("split", 6, 4), ("cas", 6, 0), ("mutex", 2, 0)]
                    .into_iter()
                    .zip(paths)
            {
                if group.len() != count || group.iter().filter(|p| p.failed()).count() != failures {
                    return Err(format!("unexpected {method} results").into());
                }
                show_paths(method, &group)?;
            }
        }
        [op, file] if op == "record" => {
            let paths = batch::explore(&[split])?;
            show_paths("split", &paths[0])?;
            let first = paths[0]
                .iter()
                .find(|p| p.failed())
                .ok_or("expected a counterexample")?;
            fs::File::create_new(file)?.write_all(first.encode().as_bytes())?;
            println!("Saved {} to {file}", first.choices().join(" "));
        }
        [op, file] if op == "replay" => {
            let path = batch::replay(split, &fs::read_to_string(file)?)?;
            show_paths("split", std::slice::from_ref(&path))?;
            show_steps(&path)?;
        }
        [method, _, _, _] => {
            let paths = batch::explore(&[(method.as_str(), funds, a, b)])?;
            show_paths(method, &paths[0])?;
        }
        _ => {
            return Err(
                "expected no arguments, batch, record FILE, replay FILE or METHOD FUNDS A B".into(),
            );
        }
    }
    Ok(())
}
