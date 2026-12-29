//! A passing libtest exit alone can mean that the filter selected no tests.
//! Require a matching completion record and consistent non-empty coverage.
use super::{
    Error, Method, MethodStatus, Options, Path, Replay, Runner, SUFFIX, Status, Suite, TestTarget,
    Value, build, fs, input, missing,
};
use crate::testing::{
    Failure, Kind,
    dst::{CONTROLS, RECEIPT},
};
use serde::Deserialize;
use serde_json::json;
use std::{fs::File, process::ExitStatus};

#[derive(Deserialize)]
struct Counts {
    seed: u64,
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
        let log = dir.join("output.log");
        let output = File::create(&log)?;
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
            .stdout(output.try_clone()?)
            .stderr(output);
        if runner.verbose {
            eprintln!("[dst-test] {} --exact {name}", self.package);
        }
        let status = runner.run_command(cmd, "dst-test", None)?;
        if !status.success() && runner.verbose {
            eprint!("{}", build::read(&log)?);
        }
        let text = build::read(&dir.join(RECEIPT))?;
        let event = serde_json::from_str(&text).map_err(|_| missing())?;
        self.record(target, options, status, event)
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
        if event["protocol"] != 1
            || event["name"] != target.name
            || event["package"] != self.package
            || event["engine"] != target.property
            || exit.code() != Some(if passed { 0 } else { 101 })
        {
            return Err(missing());
        }
        match status {
            "input_error" => return Err(input(event["error"].as_str().ok_or_else(missing)?)),
            "timeout" => return Err(Error::Timeout("dst-test")),
            "error" => return Err(Error::Evidence("DST simulation failed to run".into())),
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
        if options.seed.is_some_and(|s| s != counts.seed)
            || options.replay.is_some()
                && (status != "failed" || counts.inputs != 1 || counts.paths != 1)
            || counts.inputs > expected
            || counts.inputs > counts.paths
            || counts.samples > counts.paths
            || counts.failures > counts.paths
            || counts.interrupted != interruption.is_string()
            || !counts.interrupted && !interruption.is_null()
            || status != "failed" && (status == "interrupted") != counts.interrupted
            || status == "exhausted" && !counts.exhausted
            || (counts.failures > 0) != (status == "failed")
            || event.get("error") != Some(&Value::Null)
            || (status == "failed") == bad.is_null()
        {
            return Err(missing());
        }
        let run = &mut target.methods[0];
        target.requires = counts.rejected > 0;
        run.inputs = counts.inputs;
        run.filtered = counts.rejected;
        match status {
            "passed" | "sampled"
                if counts.inputs == expected
                    && counts.inputs > 0
                    && counts.steps > 0
                    && !counts.interrupted
                    && !counts.exhausted
                    && (status != "passed" || counts.samples == 0) =>
            {
                target.status = Status::Tested;
                run.status = MethodStatus::Passed;
            }
            "failed" if counts.inputs > 0 => {
                let token = bad["replay"].as_str().ok_or_else(missing)?;
                let replay = Replay::decode(token).map_err(|_| missing())?;
                if replay.package != self.package
                    || replay.name != target.name
                    || replay.engine != target.property
                    || replay.seed != counts.seed
                    || !replay.matches(bad)
                    || options.replay.as_ref().is_some_and(|saved| saved != token)
                    || bad["reproduced"] != options.replay.is_some()
                {
                    return Err(missing());
                }
                target.failure = Some(Failure {
                    kind: Kind::InvariantViolated,
                    method: Method::Dst,
                    message: bad["reason"].as_str().ok_or_else(missing)?.into(),
                    input: vec![("case".into(), bad["input"].to_string())],
                    result: None,
                    order: vec![],
                    replay: token.into(),
                    shrunk: false,
                    reproduced: options.replay.is_some(),
                });
                target.status = Status::Failed;
                run.status = MethodStatus::Failed;
            }
            "empty" | "exhausted" | "interrupted" => {
                let cause = interruption.as_str().unwrap_or(status);
                target.reason = Some(format!("DST {cause}"));
                run.reason = target.reason.clone();
            }
            _ => return Err(missing()),
        }
        target.dst = Some(event);
        Ok(())
    }
}
