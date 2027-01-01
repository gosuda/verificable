//! The discovery process waits for each decision. The supervisor can replay
//! an input with the same Runner before advancing the one generator.
use super::{MultipleReport, objectives::Measurements};
use crate::{
    Error,
    testing::{
        Failure, Kind, Method, MethodRun,
        harness::choices,
        run::{Executable, MISSED_PROBES},
    },
};
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    fs,
    io::{BufRead, BufReader},
    path::Path,
    thread,
    time::Duration,
};

fn evidence() -> Error {
    Error::Evidence("incomplete or inconsistent multiple failure events".into())
}

fn counts(event: &Value, run: &mut MethodRun) -> Result<(), Error> {
    let count = |key: &str| event[key].as_u64().ok_or_else(evidence);
    run.inputs = count("inputs")?;
    run.filtered = count("filtered")?;
    run.duplicates = count("duplicates")?;
    run.attempts = count("attempts")?;
    run.guided = count("guided")?;
    run.unchecked = count("unchecked")?;
    Ok(())
}

#[derive(Deserialize)]
struct Candidate {
    kind: String,
    site: Option<String>,
    message: String,
    result: Option<String>,
    input: BTreeMap<String, String>,
    replay: String,
    shrunk: bool,
    reproduced: bool,
}

impl Candidate {
    /// A fresh run must consume the entire tape and agree on the site, even
    /// when the next failure has the very same kind and message.
    fn replay(&self, native: &Executable<'_>) -> Result<bool, Error> {
        let path = native.runner.dir.join("confirmation.jsonl");
        fs::File::create(&path)?;
        native.runner.run_subject(
            "confirmation",
            &native.program,
            &[
                "0",
                "../confirmation.jsonl",
                &native.seed.to_string(),
                "confirm",
                &self.replay,
            ],
        )?;
        let output = fs::read_to_string(path)?;
        let events = output
            .lines()
            .map(serde_json::from_str::<Value>)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|_| evidence())?;
        match events.as_slice() {
            [case, last] if case["event"] == "case" && case["replay"] == self.replay => {
                match last["event"].as_str() {
                    Some("slow") => Err(Error::Timeout("confirmation")),
                    Some("stale") => Ok(false),
                    Some("corpus") if last["replay"] == self.replay => Ok(last["input"]
                        == json!(self.input)
                        && last["site"] == json!(self.site)
                        && last["failure"] == json!([self.kind, self.message, self.result])),
                    _ => Err(evidence()),
                }
            }
            [last] if last["event"] == "stale" => Ok(false),
            _ => Err(evidence()),
        }
    }
}

type Sites = HashSet<(&'static str, Option<String>)>;

fn confirm(
    native: &Executable<'_>,
    path: &Path,
    seen: &mut Sites,
    report: &mut MultipleReport,
) -> Result<(), Error> {
    let event: Value = serde_json::from_slice(&fs::read(path)?).map_err(|_| evidence())?;
    if event["event"] != "fail" || event["order"] != json!([]) || event.get("result").is_none() {
        return Err(evidence());
    }
    // Keep progress even if the deadline expires before a final event.
    counts(&event, &mut report.report.targets[0].methods[0])?;
    let candidate = Candidate::deserialize(&event).map_err(|_| evidence())?;
    let kind = match Kind::parse(&candidate.kind) {
        Some(
            kind @ (Kind::FunctionPanicked
            | Kind::EnsuresPanicked
            | Kind::RequiresPanicked
            | Kind::InvariantPanicked
            | Kind::EnsuresViolated
            | Kind::InvariantViolated),
        ) => kind,
        _ => return Err(evidence()),
    };
    if !seen.insert((kind.as_str(), candidate.site.clone()))
        || choices::decode(&candidate.replay).is_none()
    {
        return Err(evidence());
    }
    let located = !candidate.kind.ends_with("_panicked") || candidate.site.is_some();
    let checked = if located && candidate.reproduced {
        candidate.replay(native)
    } else {
        Ok(false)
    };
    let reproduced = matches!(checked, Ok(true));
    let failure = Failure {
        kind,
        method: Method::Pbt,
        message: candidate.message,
        input: candidate.input.into_iter().collect(),
        result: candidate.result,
        order: Vec::new(),
        replay: candidate.replay,
        shrunk: reproduced && candidate.shrunk,
        reproduced,
    };
    if reproduced {
        report.failures.push(failure);
    } else if !located || checked.is_err() {
        report.unconfirmed.push(failure);
    } else {
        report.unstable.push(failure);
    }
    checked.map(drop)
}

pub(super) fn explore(
    native: &Executable<'_>,
    cases: usize,
    report: &mut MultipleReport,
) -> Result<Option<Measurements>, Error> {
    let runner = native.runner;
    let program = &native.program;
    let (fixed, limit, order) = native.exploration(Method::Pbt);
    let (seed, cases) = (native.seed.to_string(), cases.to_string());
    let args = [
        "0",
        "../many.jsonl",
        &seed,
        "many",
        &cases,
        limit,
        fixed,
        order,
    ];
    let pending = runner.dir.join("pending");
    let mut seen = Sites::new();
    let generated = thread::scope(|scope| {
        let child = thread::Builder::new()
            .spawn_scoped(scope, || runner.run_subject("test", program, &args))?;
        while !child.is_finished() {
            if !pending.try_exists()? {
                runner.pause("test", Duration::from_millis(10))?;
                continue;
            }
            let check = confirm(native, &pending, &mut seen, report);
            if check.is_err() || report.failures.len() == report.limit {
                fs::rename(&pending, runner.dir.join("stop"))?;
                check?;
                break;
            }
            fs::remove_file(&pending)?;
        }
        child.join().map_err(|_| evidence())?
    });
    generated?;
    finish(native, &seen, &mut report.report.targets[0].methods[0])
}

/// Only a complete final event can establish that a function passed. Keep
/// the last available counters on an interrupted run.
fn finish(
    native: &Executable<'_>,
    seen: &Sites,
    run: &mut MethodRun,
) -> Result<Option<Measurements>, Error> {
    let path = native.runner.dir.join("many.jsonl");
    let mut done = false;
    let mut measurements = None;
    let mut cases = 0;
    for (i, line) in BufReader::new(fs::File::open(path)?).lines().enumerate() {
        if done {
            return Err(evidence());
        }
        if i % 256 == 0 {
            native.runner.remaining("test")?;
        }
        let event: Value = serde_json::from_str(&line?).map_err(|_| evidence())?;
        match event["event"].as_str() {
            Some("case") => {
                cases += 1;
                continue;
            }
            Some("slow") => {
                counts(&event, run)?;
                return Err(Error::Timeout("test"));
            }
            Some("done") => {
                done = true;
                if let Some(data) = event.get("measure") {
                    measurements = Some(Measurements::deserialize(data).map_err(|_| evidence())?);
                }
            }
            Some("unchecked") => {
                return Err(Error::Evidence(
                    "the test program lacks overflow checks or debug assertions".into(),
                ));
            }
            _ => return Err(evidence()),
        }
        counts(&event, run)?;
        let panics = event["requires_panics"].as_u64().ok_or_else(evidence)?;
        let actual = run
            .inputs
            .checked_add(run.filtered)
            .and_then(|n| n.checked_add(panics))
            .ok_or_else(evidence)?;
        let guard_sites = seen
            .iter()
            .filter(|(kind, _)| *kind == "requires_panicked")
            .count() as u64;
        if actual.checked_add(run.duplicates) != Some(run.attempts)
            || run.guided > run.attempts
            || run.unchecked > 0
            || actual > cases
            || (seen.is_empty() && actual != cases)
            || (panics > 0 && guard_sites == 0)
            || guard_sites > panics
            || seen.len() as u64 - guard_sites > run.inputs
            || event["observations"] != seen.len()
        {
            return Err(evidence());
        }
        run.exhaustive = event["exhaustive"].as_bool().ok_or_else(evidence)?;
        if event["missed_probes"].as_bool().ok_or_else(evidence)? {
            run.reason = Some(MISSED_PROBES.into());
        }
    }
    native.runner.remaining("test")?;
    done.then_some(measurements).ok_or_else(evidence)
}
