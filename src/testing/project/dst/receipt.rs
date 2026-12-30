//! A passing libtest exit alone can mean that the filter selected no tests.
//! Require a matching completion record and consistent non-empty coverage.
use super::{
    Error, MethodStatus, Options, Path, Replay, Runner, SUFFIX, Status, Suite, TestTarget, Value,
    build, fs, input, missing,
};
use crate::testing::{
    Failure, Generation, Kind,
    dst::{CONTROLS, RECEIPT, thread_stage},
};
use serde::Deserialize;
use serde_json::json;
use std::process::{ExitStatus, Stdio};

#[derive(Deserialize)]
struct Counts {
    seed: u64,
    probes: u64,
    attempts: u64,
    inputs: u64,
    rejected: u64,
    duplicates: u64,
    exhausted: bool,
    paths: u64,
    samples: u64,
    steps: u64,
    interrupted: bool,
    failures: u64,
}

// Older receipts and real Tokio properties have no seeded schedule counters.
// Never reconstruct them from the batch total: round robin restarts per input.
fn sampling_receipt(event: &Value, counts: &Counts, real: bool, retry: bool) -> bool {
    let (samples, starts) = match (event.get("seeded_samples"), event.get("seeded_starts")) {
        (None, None) => return true,
        (Some(s), Some(t)) if !real => (s.as_u64(), t.as_u64()),
        _ => return false,
    };
    let (Some(samples), Some(starts)) = (samples, starts) else {
        return false;
    };
    let Some(round_robins) = counts.samples.checked_sub(samples) else {
        return false;
    };
    let stopped = counts.interrupted
        && counts.samples < counts.paths
        && matches!(
            event["interruption"].as_str(),
            Some("StepLimit" | "Blocked")
        );
    starts
        .checked_sub(samples)
        .is_some_and(|n| n <= u64::from(stopped))
        && round_robins <= counts.inputs.saturating_mul(2)
        // A seeded input must spend two round robins before its first
        // seeded start. Every other counted input also needs a path.
        && (starts == 0 || round_robins >= 2 && counts.paths.saturating_sub(counts.inputs) > starts)
        && (retry || samples > 0 || !event["failure"]["path_seed"].is_u64())
}

#[test]
fn legacy_receipts_remain_valid_but_inconsistent_seeded_counts_do_not() {
    let mut counts = Counts {
        seed: 0,
        probes: 0,
        attempts: 2,
        inputs: 2,
        rejected: 0,
        duplicates: 0,
        exhausted: false,
        paths: 8,
        samples: 6,
        steps: 8,
        interrupted: false,
        failures: 0,
    };
    let valid = |e| sampling_receipt(&e, &counts, false, false);
    assert!(valid(json!({})));
    assert!(valid(json!({"seeded_samples":2, "seeded_starts":2})));
    for bad in [
        json!({"seeded_samples":2}),
        json!({"seeded_samples":2, "seeded_starts":null}),
        json!({"seeded_samples":2, "seeded_starts":1}),
        json!({"seeded_samples":2, "seeded_starts":3}),
        json!({"seeded_samples":7, "seeded_starts":7}),
        json!({"seeded_samples":5, "seeded_starts":5}),
        json!({"seeded_samples":0, "seeded_starts":0}),
    ] {
        assert!(!valid(bad));
    }
    counts.interrupted = true;
    let stopped = json!({"seeded_samples":2, "seeded_starts":3, "interruption":"Blocked"});
    assert!(sampling_receipt(&stopped, &counts, false, false));
    assert!(!sampling_receipt(&stopped, &counts, true, false));
    counts.inputs = 5;
    assert!(!sampling_receipt(&stopped, &counts, false, false));
}

// New engines must identify both what was controlled and what a retry
// observed. The original model and threads receipts predate these fields.
fn async_receipt(engine: &str, event: &Value, counts: &Counts, retry: bool) -> bool {
    let real = engine == "tokio";
    if !real && engine != "sim" {
        return true;
    }
    if real
        && (counts.paths != 0
            || counts.samples != 0
            || counts.steps != 0
            || counts.failures > counts.inputs.min(1)
            || event["status"] == "passed")
    {
        return false;
    }
    let outcome = if retry && event["status"] == "failed" {
        if real && event["failure"]["reproduced"] == false {
            json!("different_failure")
        } else {
            json!("same_failure")
        }
    } else if retry && real && event["status"] == "not_reproduced" {
        json!("passed")
    } else {
        Value::Null
    };
    let mode = if real {
        "input_only"
    } else {
        "controlled_path"
    };
    event["schedule_controlled"] == !real
        && event["replay_mode"] == mode
        && event.get("replay_outcome") == Some(&outcome)
}

impl Suite {
    pub(super) fn execute(
        &self,
        runner: &Runner<'_>,
        exe: &Path,
        index: usize,
        target: &mut TestTarget,
        options: &Options,
    ) -> Result<(), Error> {
        let dir = runner.dir.join(format!("run-{index}"));
        fs::create_dir(&dir)?;
        let mut cmd = build::subject(exe, &dir, target.property == "threads");
        let name = format!("{}{SUFFIX}", target.name);
        cmd.args(["--exact", &name, "--nocapture"])
            .env(
                CONTROLS,
                json!([
                    options.seed,
                    options.cases,
                    options.replay,
                    self.edition.as_str()
                ])
                .to_string(),
            )
            // Test output can contain source, private data or replay tokens.
            // Only the checked receipt is a source of diagnostics.
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if runner.verbose {
            eprintln!("[dst-test] {} --exact {name}", self.package);
        }
        let status = runner.run_command(cmd, "dst-test", None)?;
        let text = build::read(&dir.join(RECEIPT))?;
        let event = serde_json::from_str(&text).map_err(|_| missing())?;
        let result = self.record(target, options, status, event);
        if runner.verbose
            && let Err(Error::Evidence(reason)) = &result
        {
            eprintln!("[dst-test] {reason}");
        }
        result
    }

    fn record(
        &self,
        target: &mut TestTarget,
        options: &Options,
        exit: ExitStatus,
        event: Value,
    ) -> Result<(), Error> {
        let status = event["status"].as_str().ok_or_else(missing)?;
        let passed = matches!(status, "passed" | "sampled");
        let real = target.property == "tokio";
        let run_error = if real {
            "Tokio property test failed to run"
        } else {
            "DST simulation failed to run"
        };
        if event["protocol"] != 1
            || event["name"] != target.name
            || event["package"] != self.package
            || event["engine"] != target.property
            || exit.code() != Some(if passed { 0 } else { 101 })
        {
            return Err(missing());
        }
        let stage = event["stage"]
            .as_str()
            .and_then(thread_stage)
            .filter(|_| target.property == "threads");
        match status {
            "input_error" => return Err(input(event["error"].as_str().ok_or_else(missing)?)),
            "timeout" => return Err(Error::Timeout(stage.unwrap_or("dst-test"))),
            "error" if event.get("seed").is_none() => {
                return Err(Error::Evidence(stage.map_or_else(
                    || run_error.to_owned(),
                    |stage| format!("DST simulation failed during {stage}"),
                )));
            }
            _ => {}
        }
        let counts: Counts = serde_json::from_value(event.clone()).map_err(|_| missing())?;
        let expected = counts
            .attempts
            .checked_sub(counts.rejected)
            .and_then(|n| n.checked_sub(counts.duplicates))
            .ok_or_else(missing)?;
        let bad = event.get("failure").ok_or_else(missing)?;
        let interruption = event.get("interruption").ok_or_else(missing)?;
        let generation = match event.get("generation") {
            Some(Value::Null) => None,
            Some(mode) => Some(
                [Generation::Direct, Generation::Partial, Generation::Filter]
                    .into_iter()
                    .find(|g| mode == g.as_str())
                    .ok_or_else(missing)?,
            ),
            None => return Err(missing()),
        };
        let retry = options.replay.is_some();
        if let Some(token) = &options.replay
            && (real || target.property == "sim")
            && (counts.attempts != 1
                || counts.exhausted
                || counts.interrupted
                // A failure carries a checked token. A successful retry
                // has no failure record to cross-check against the seed.
                || status == "not_reproduced"
                    && Replay::decode(token).map_err(|_| missing())?.seed != counts.seed)
        {
            return Err(missing());
        }
        if !async_receipt(target.property, &event, &counts, retry)
            || !sampling_receipt(&event, &counts, real, retry)
            || options.seed.is_some_and(|s| s != counts.seed)
            || retry
                && (status != "failed" && !(real && status == "not_reproduced")
                    || counts.inputs != 1
                    || counts.paths != u64::from(!real)
                    || counts.samples != 0
                    || counts.probes > 0)
            || generation.is_none() && (counts.rejected > 0 || counts.probes > 0)
            || counts.inputs > expected
            || !real && counts.inputs > counts.paths
            || counts.samples > counts.paths
            || !real && counts.failures > counts.paths
            || counts.interrupted != interruption.is_string()
            || !counts.interrupted && !interruption.is_null()
            || !matches!(status, "failed" | "error")
                && (status == "interrupted") != counts.interrupted
            || status == "exhausted" && !counts.exhausted
            || status != "error" && (counts.failures > 0) != (status == "failed")
            || status != "error" && event.get("error") != Some(&Value::Null)
            || (counts.failures > 0) == bad.is_null()
        {
            return Err(missing());
        }
        if counts.failures > 0 {
            // A later error (for example in the shrink predicate) does
            // not erase the failing path found during the search.
            if counts.inputs == 0 {
                return Err(missing());
            }
            target.failure = Some(self.failure(target, options, counts.seed, bad)?);
        }
        let run = &mut target.methods[0];
        target.requires = generation.is_some();
        target.generation = generation;
        run.inputs = counts.inputs;
        run.filtered = counts.rejected;
        run.duplicates = counts.duplicates;
        if options.replay.is_none() {
            // MethodRun includes probes. The Cases report keeps them separate.
            run.attempts = counts
                .attempts
                .checked_add(counts.probes)
                .ok_or_else(missing)?;
            if matches!(generation, Some(Generation::Direct | Generation::Partial)) {
                run.guided = counts.attempts;
            }
        }
        match status {
            "error" => {
                run.reason = Some(event["error"].as_str().ok_or_else(missing)?.to_owned());
                target.dst = Some(event);
                return Err(Error::Evidence(run_error.into()));
            }
            "passed" | "sampled"
                if counts.inputs == expected
                    && counts.inputs > 0
                    && (real || counts.steps > 0)
                    && !counts.interrupted
                    && !counts.exhausted
                    && (status != "passed" || counts.samples == 0) =>
            {
                target.status = Status::Tested;
                run.status = MethodStatus::Passed;
            }
            "failed" => {
                target.status = Status::Failed;
                run.status = MethodStatus::Failed;
            }
            "not_reproduced" if real && retry => {
                target.reason =
                    Some("Tokio input passed on retry, recorded failure was not reproduced".into());
                run.reason = target.reason.clone();
            }
            "empty" | "exhausted" | "interrupted" => {
                let cause = interruption.as_str().unwrap_or(status);
                let test = if real { "Tokio property test" } else { "DST" };
                target.reason = Some(format!("{test} {cause}"));
                run.reason = target.reason.clone();
            }
            _ => return Err(missing()),
        }
        target.dst = Some(event);
        Ok(())
    }

    fn failure(
        &self,
        target: &TestTarget,
        options: &Options,
        seed: u64,
        bad: &Value,
    ) -> Result<Failure, Error> {
        let reproduced = bad["reproduced"].as_bool().ok_or_else(missing)?;
        let token = match bad["replay"].as_str() {
            Some(token) => {
                let replay = Replay::decode(token).map_err(|_| missing())?;
                if let Some(saved) = &options.replay
                    && saved != token
                    && !replay.different_failure(&Replay::decode(saved).map_err(|_| missing())?)
                {
                    return Err(missing());
                }
                if replay.package != self.package
                    || replay.name != target.name
                    || replay.engine != target.property
                    || replay.seed != seed
                    || !replay.matches(bad)
                    || reproduced != (options.replay.as_deref() == Some(token))
                {
                    return Err(missing());
                }
                token
            }
            None if Replay::matches_unavailable(
                &self.package,
                &target.name,
                target.property,
                seed,
                bad,
                options.replay.as_deref(),
            ) =>
            {
                ""
            }
            None => return Err(missing()),
        };
        let case = if bad["input_truncated"] == true {
            format!(
                "{}… ({} JSON bytes, truncated)",
                bad["input"].as_str().ok_or_else(missing)?,
                bad["input_bytes"].as_u64().ok_or_else(missing)?
            )
        } else if bad.get("input_encoding").is_some() {
            bad["input"].as_str().ok_or_else(missing)?.to_owned()
        } else {
            bad["input"].to_string()
        };
        let message = bad["reason"].as_str().ok_or_else(missing)?;
        Ok(Failure {
            kind: if target.property == "tokio" && message.starts_with("panic: ") {
                Kind::FunctionPanicked
            } else {
                Kind::InvariantViolated
            },
            method: target.methods[0].method,
            message: message.into(),
            input: vec![("case".into(), case)],
            result: None,
            order: vec![],
            replay: token.into(),
            shrunk: false,
            reproduced,
        })
    }
}
