//! Compile the caller's source once. Every case runs in a fresh process
//! and must return an explicit verdict, even if its exit status is zero.
use super::{
    Edition, Error, Outcome, Report, digest, evidence, input_digest,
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
use std::{fs, path::Path};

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
    for (index, ((_, case), row)) in cases.iter().zip(&mut report.cases).enumerate() {
        let token = arguments(function, &case.replay)?;
        if program.overlapping()
            && !choices::decode(token).is_some_and(|words| words.first() == Some(&0))
        {
            continue;
        }
        row.outcome = replay(runner, &executable, index, token, case)?;
    }
    Ok(())
}

fn replay(
    runner: &Runner<'_>,
    executable: &Path,
    index: usize,
    token: &str,
    case: &Case,
) -> Result<Outcome, Error> {
    let name = format!("event-{index}.jsonl");
    runner.run_subject(
        "corpus",
        executable,
        &["0", &format!("../{name}"), "0", "corpus", token],
    )?;
    let text = fs::read_to_string(runner.dir.join(name))?;
    let events: Vec<Value> = text
        .lines()
        .map(serde_json::from_str)
        .collect::<Result<_, _>>()
        .map_err(|_| evidence())?;
    let Some(last) = events.last() else {
        return Err(evidence());
    };
    match last["event"].as_str() {
        Some("stale") => return Ok(Outcome::Stale),
        Some("slow") => return Err(Error::Timeout("corpus")),
        Some("corpus")
            if events.len() == 2
                && events[0]["event"] == "case"
                && events[0]["replay"] == token
                && last["replay"] == token
                && last["input"].is_object() => {}
        _ => return Err(evidence()),
    }
    if input_digest(&last["input"]).ok_or_else(evidence)? != case.observations {
        return Ok(Outcome::Stale);
    }
    match last.get("failure") {
        Some(Value::Null) => Ok(Outcome::Passed),
        Some(failure) if failure.as_array().is_some_and(|v| v.len() == 3) => {
            Ok(if digest(failure) == case.failure {
                Outcome::SameFailure
            } else {
                Outcome::DifferentFailure
            })
        }
        _ => Err(evidence()),
    }
}
