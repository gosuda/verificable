//! Compile the caller's source once. Every case runs in a fresh process
//! and must return an explicit verdict, even if its exit status is zero.
use super::{
    Edition, Error, Outcome, Report, digest, evidence,
    store::{Case, Test, arguments},
};
use crate::{
    process::Runner,
    testing::{
        Class, Method, MethodStatus, Tester, analyze, generic,
        harness::choices,
        program::{self, Flavor},
    },
};
use serde_json::Value;
use std::{collections::BTreeMap, fs, io::Read, path::Path};
use tempfile::NamedTempFile;

pub(super) fn run(
    runner: &Runner<'_>,
    path: &str,
    function: &str,
    edition: Edition,
    cases: &[(String, Case)],
    report: &mut Report,
) -> Result<(), Error> {
    let source = match fs::read_to_string(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result?,
    };
    let selection = generic::Selection::new(Some(function))?;
    let file = analyze::selected(&source, &selection)?;
    let tester = Tester {
        edition,
        ..Tester::default()
    };
    let Ok((plan, selected)) = tester.prepare(&file, selection.name(), true) else {
        return Ok(());
    };
    let ([target], [item]) = (plan.targets.as_slice(), selected.as_slice()) else {
        return Ok(());
    };
    let Test::File {
        property,
        requires,
        asynchronous,
        ..
    } = &cases[0].1.test
    else {
        return Err(evidence());
    };
    if target.name != function
        || target.property != property
        || target.requires != *requires
        || target.classes.contains(&Class::Unsafe)
        || target.classes.contains(&Class::Async) != *asynchronous
        || !target.methods.iter().any(|m| {
            m.method == Method::Pbt && m.status == MethodStatus::Missing && m.reason.is_none()
        })
    {
        return Ok(());
    }
    let plan = program::check(item).map_err(Error::Input)?;
    let flavor = if plan.real_tokio() {
        report.engine = "tokio".into();
        Flavor::Tokio
    } else if plan.overlap.is_some() {
        if target.methods.iter().any(|run| {
            matches!(run.method, Method::Schedules | Method::Cancellation)
                && run.status == MethodStatus::Missing
                && run.reason.is_none()
        }) {
            Flavor::Shuttle
        } else {
            Flavor::Plain
        }
    } else {
        Flavor::Direct
    };
    let program = program::generate(&source, &file, &selected, flavor, edition)?;
    program.prepare(runner)?.map_err(Error::Evidence)?;
    let executable = program.compile(runner)?;
    fs::create_dir(runner.dir.join("run"))?;
    for ((_, case), row) in cases.iter().zip(&mut report.cases) {
        let token = arguments(function, &case.replay)?;
        if program.overlapping()
            && !choices::decode(token).is_some_and(|words| words.first() == Some(&0))
        {
            continue;
        }
        if let Some(result) = Replay::Regression.observe(runner, &executable, token)? {
            row.outcome = result.outcome(&case.observations, &case.failure);
        }
    }
    Ok(())
}

#[derive(PartialEq)]
pub(super) struct Observation {
    pub input: BTreeMap<String, String>,
    pub failure: Option<(String, String, Option<String>)>,
}

impl Observation {
    pub fn outcome(&self, input: &str, failure: &str) -> Outcome {
        if digest(&self.input) != input {
            return Outcome::Stale;
        }
        match &self.failure {
            None => Outcome::Passed,
            Some(found) if digest(found) == failure => Outcome::SameFailure,
            Some(_) => Outcome::DifferentFailure,
        }
    }
}

// Both permanent regressions and private examples require exact consumption
// of the tape. Ordinary --replay may fill missing draws with zero.
pub(super) enum Replay {
    Regression,
    Example(usize),
}

impl Replay {
    pub fn observe(
        self,
        runner: &Runner<'_>,
        executable: &Path,
        token: &str,
    ) -> Result<Option<Observation>, Error> {
        let (stage, index, limit) = match self {
            Self::Regression => ("corpus", 0, u64::MAX),
            Self::Example(index) => ("examples", index, 16 * 1024 * 1024),
        };
        let evidence = || Error::Evidence(format!("could not confirm the {stage} replay result"));
        let sink = NamedTempFile::new_in(runner.dir)?;
        let name = sink
            .path()
            .file_name()
            .and_then(|p| p.to_str())
            .ok_or_else(evidence)?;
        runner.run_subject(
            stage,
            executable,
            &[
                &index.to_string(),
                &format!("../{name}"),
                "0",
                "corpus",
                token,
            ],
        )?;
        let mut text = String::new();
        sink.take(limit.saturating_add(1))
            .read_to_string(&mut text)?;
        if text.len() as u64 > limit {
            return Err(evidence());
        }
        let mut lines = text.lines();
        let first: Value =
            serde_json::from_str(lines.next().ok_or_else(evidence)?).map_err(|_| evidence())?;
        if first["event"] == "stale" && lines.next().is_none() {
            return Ok(None);
        }
        let mut last: Value =
            serde_json::from_str(lines.next().ok_or_else(evidence)?).map_err(|_| evidence())?;
        if lines.next().is_some() || first["event"] != "case" || first["replay"] != token {
            return Err(evidence());
        }
        match last["event"].as_str() {
            Some("stale") => return Ok(None),
            Some("slow") => return Err(Error::Timeout(stage)),
            Some("corpus") if last["replay"] == token && last["input"].is_object() => {}
            _ => return Err(evidence()),
        }
        let failure = last.get_mut("failure").ok_or_else(evidence)?.take();
        Ok(Some(Observation {
            input: serde_json::from_value(last["input"].take()).map_err(|_| evidence())?,
            failure: serde_json::from_value(failure).map_err(|_| evidence())?,
        }))
    }
}
