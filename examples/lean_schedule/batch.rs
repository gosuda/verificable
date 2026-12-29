//! Feed a whole set of property-test inputs to one Lean process.
//!
//! From a sibling Cargo example, use `#[path = "lean_schedule/batch.rs"] mod batch;`
//! and `let runs = batch::explore(&[("cas", 10000, 7000, 3000)])?;`.
//! The outer vector follows input order, including repeated inputs. Each inner
//! vector contains every schedule in the scheduler's deterministic order.
//! `batch::replay(input, &path.encode())?` checks a saved path on a fresh graph.
//!
//! The command `cargo run --locked --quiet --example lean_schedule -- batch`
//! reads a JSON array such as `[["split",10000,7000,7000],["mutex",0,1,2]]`
//! from stdin and returns one array of encoded recording strings per input.
//! Run `cargo test --locked --example lean_schedule -- --include-ignored --test-threads=1`
//! for generated u64 triples, boundary cases and a saved counterexample.
use serde_json::Value;
use std::{
    error::Error,
    fs,
    io::{BufRead, BufReader, Write},
    path::Path,
    process::{Command, Stdio},
};
use verificable::testing::schedule::lean::{Graph, Recording};

type Result<T> = std::result::Result<T, Box<dyn Error>>;
const DIR: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/examples/lean_schedule");

/// Method (split, cas or mutex), initial funds, A's request, B's request.
pub type Input<'a> = (&'a str, u64, u64, u64);

/// Read Lean's exact approval total. JSON integers wider than u64 would be
/// rounded by serde_json::Value, so those totals arrive as decimal strings.
pub fn approved(snapshot: &str) -> Result<u128> {
    let state: Value = serde_json::from_str(snapshot)?;
    let total = &state["approved"];
    if let Some(n) = total.as_u64() {
        return Ok(n.into());
    }
    let decimal = total.as_str().ok_or("invalid approval total")?;
    let n: u128 = decimal.parse()?;
    if n <= u128::from(u64::MAX) || n > 2 * u128::from(u64::MAX) || n.to_string() != decimal {
        return Err("invalid wide approval total".into());
    }
    Ok(n)
}

/// Explore and strictly replay all paths, including failures, for every input.
pub fn explore(inputs: &[Input<'_>]) -> Result<Vec<Vec<Recording>>> {
    run(inputs, None)
}

/// Rebuild this input's graph, check the saved observations and run the
/// original choices through the same Lean transition again.
pub fn replay(input: Input<'_>, encoded: &str) -> Result<Recording> {
    run(&[input], Some(encoded))?
        .into_iter()
        .flatten()
        .next()
        .ok_or_else(|| "missing replay".into())
}

// Read from disk even when a later replay uses the same Rust binary.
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
        .iter()
        .map(|f| fs::read_to_string(Path::new(DIR).join(f)))
        .collect::<std::io::Result<Vec<_>>>()?;
    Ok(serde_json::to_vec(&text)?)
}

fn run(inputs: &[Input<'_>], saved: Option<&str>) -> Result<Vec<Vec<Recording>>> {
    if inputs.is_empty() {
        return Err("expected at least one input".into());
    }
    let source = sources()?;
    let build = Command::new("lake")
        .current_dir(DIR)
        .args(["--rehash", "--wfail", "build", "Proofs", "refund_batch"])
        .output()?;
    if !build.status.success() {
        return Err(format!(
            "Lean build failed\n{}{}",
            String::from_utf8_lossy(&build.stdout),
            String::from_utf8_lossy(&build.stderr)
        )
        .into());
    }
    let exe = Path::new(DIR)
        .join(".lake/build/bin/refund_batch")
        .with_extension(std::env::consts::EXE_EXTENSION);
    let mut child = Command::new(exe)
        .arg("batch")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let result = exchange(
        &source,
        inputs,
        saved,
        child.stdin.take().expect("piped stdin"),
        BufReader::new(child.stdout.take().expect("piped stdout")),
    );
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let paths = result?;
    if !status.success() {
        return Err(format!("Lean batch failed with {status}").into());
    }
    if source != sources()? {
        return Err("model changed during execution".into());
    }
    Ok(paths)
}

// Keep the wire traffic bounded by one model regardless of the batch size.
// An input is followed by the exact DST choices, never expected outcomes.
fn exchange(
    source: &[u8],
    inputs: &[Input<'_>],
    saved: Option<&str>,
    mut stdin: impl Write,
    stdout: impl BufRead,
) -> Result<Vec<Vec<Recording>>> {
    let mut lines = stdout.lines();
    let mut results = Vec::with_capacity(inputs.len());
    for &(method, funds, a, b) in inputs {
        let args = [
            method.to_owned(),
            funds.to_string(),
            a.to_string(),
            b.to_string(),
        ];
        let input = serde_json::to_string(&args)?;
        writeln!(stdin, "{input}")?;
        stdin.flush()?;
        let line = lines.next().ok_or("missing graph")??;
        let (echo, export): ([String; 4], String) = serde_json::from_str(&line)?;
        if echo != args {
            return Err("Lean returned a graph for a different input".into());
        }
        let graph = Graph::from_export(source, input.as_bytes(), &export)?;
        let paths = match saved {
            Some(encoded) => vec![graph.replay(encoded)?],
            None => graph.explore()?,
        };
        let choices: Vec<_> = paths.iter().map(Recording::choices).collect();
        writeln!(stdin, "{}", serde_json::to_string(&choices)?)?;
        stdin.flush()?;
        let replay = lines.next().ok_or("missing Lean replay")??;
        let direct: Vec<Value> = serde_json::from_str(&replay)?;
        if direct
            .into_iter()
            .ne(paths.iter().map(Recording::observations))
        {
            return Err(format!("direct Lean replay disagreed for {input}").into());
        }
        for path in &paths {
            if graph.replay(&path.encode())? != *path {
                return Err("recording did not round-trip".into());
            }
        }
        results.push(paths);
    }
    drop(stdin);
    if lines.next().is_some() {
        return Err("trailing Lean batch response".into());
    }
    Ok(results)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reject_stale_source_misrouted_graph_and_inexact_replays() {
        let graph = json!([
            ["go"],
            [
                ["start", false, false, ["go"], [1]],
                ["done", true, false, [], [null]],
            ]
        ]);
        let header = json!([["split", "0", "1", "2"], graph.to_string()]);
        let replay = json!([[[[["go"], "go"]], ["start", "done"], false]]);
        let valid = format!("{header}\n{replay}\n");
        let run = |data: &str, source: &[u8], saved: Option<&str>| {
            exchange(
                source,
                &[("split", 0, 1, 2)],
                saved,
                Vec::new(),
                data.as_bytes(),
            )
        };
        let paths = run(&valid, b"source", None).unwrap();
        let saved = paths[0][0].encode();
        assert!(run(&valid, b"changed rule", Some(&saved)).is_err());
        for bad in [
            valid.replace("split", "mutex"),
            format!("{header}\n"),
            format!("{header}\n[]\n"),
            format!(
                "{header}\n{}\n",
                replay.to_string().replace("done", "other")
            ),
            format!("{valid}[]\n"),
        ] {
            assert!(run(&bad, b"source", None).is_err());
        }
    }

    #[test]
    fn reject_rounded_or_out_of_range_totals() {
        for invalid in [
            "18446744073709551616",
            "1.0",
            "-1",
            r#""1""#,
            r#""+18446744073709551616""#,
            r#""36893488147419103231""#,
        ] {
            assert!(approved(&format!(r#"{{"approved":{invalid}}}"#)).is_err());
        }
    }
}
