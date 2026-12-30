//! The actual dst_test! still owns the model, inputs, runtime and checks.
//! The parent accepts only a matching receipt from the isolated test.
use super::{
    Error, Outcome, Report, digest, evidence,
    store::{Case, Test},
};
use crate::{
    process::Runner,
    testing::{dst, project},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt::Arguments, fs, process::Stdio};

pub(in crate::testing) const CONTROL: &str = "VERIFICABLE_CORPUS_V1";

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(in crate::testing) struct Expectation {
    case: String,
    observations: String,
    failure: String,
}

impl Expectation {
    pub(in crate::testing) fn controlled(
        &self,
        trace: Arguments<'_>,
        states: Arguments<'_>,
        reason: Option<&str>,
    ) -> Result<Value, Error> {
        if digest(&(trace, states)) != self.observations {
            return Err(Error::Input(
                "changed regression path or observations".into(),
            ));
        }
        Ok(self.verdict(reason))
    }

    #[cfg(feature = "tokio")]
    pub(in crate::testing) fn input_only(&self, reason: Option<&str>) -> Value {
        self.verdict(reason)
    }

    fn verdict(&self, reason: Option<&str>) -> Value {
        let outcome = match reason {
            None => Outcome::Passed,
            Some(reason) if digest(&reason) == self.failure => Outcome::SameFailure,
            Some(_) => Outcome::DifferentFailure,
        };
        json!({
            "status": if reason.is_some() { "failed" } else { "passed" },
            "corpus": {"version": 1, "case": self.case, "outcome": outcome},
        })
    }
}

pub(super) fn run(
    runner: &Runner<'_>,
    package: &str,
    name: &str,
    cases: &[(String, Case)],
    report: &mut Report,
) -> Result<(), Error> {
    let Test::Scenario {
        engine, edition, ..
    } = &cases[0].1.test
    else {
        return Err(evidence());
    };
    let Some(command) = project::corpus_command(runner, package, name, engine, edition)? else {
        return Ok(());
    };
    for (index, ((_, case), row)) in cases.iter().zip(&mut report.cases).enumerate() {
        let dir = runner.dir.join(format!("regression-{index}"));
        fs::create_dir(&dir)?;
        let mut cmd = command(&dir);
        let request = Expectation {
            case: digest(case),
            observations: case.observations.clone(),
            failure: case.failure.clone(),
        };
        cmd.env(
            dst::CONTROLS,
            json!([null, null, case.replay, edition]).to_string(),
        )
        .env(
            CONTROL,
            serde_json::to_string(&request).map_err(|_| evidence())?,
        )
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        let exit = runner.run_command(cmd, "corpus", None)?;
        let path = dir.join(dst::RECEIPT);
        let meta = fs::symlink_metadata(&path).map_err(|_| evidence())?;
        if !meta.is_file() || meta.len() > 64 * 1024 {
            return Err(evidence());
        }
        let event: Value = serde_json::from_slice(&fs::read(path)?).map_err(|_| evidence())?;
        if event["protocol"] != 1
            || event["package"] != package
            || event["name"] != name
            || event["engine"] != *engine
        {
            return Err(evidence());
        }
        let status = event["status"].as_str();
        match (exit.code(), status) {
            (Some(101), Some("input_error")) => continue,
            (Some(101), Some("timeout")) => return Err(Error::Timeout("corpus")),
            (Some(0), Some("passed")) | (Some(101), Some("failed")) => {}
            _ => return Err(evidence()),
        }
        let receipt = &event["corpus"];
        if receipt["version"] != 1 || receipt["case"] != request.case {
            return Err(evidence());
        }
        row.outcome = match (status, receipt["outcome"].as_str()) {
            (Some("passed"), Some("passed")) => Outcome::Passed,
            (Some("failed"), Some("same_failure")) => Outcome::SameFailure,
            (Some("failed"), Some("different_failure")) => Outcome::DifferentFailure,
            _ => return Err(evidence()),
        };
    }
    Ok(())
}
