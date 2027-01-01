//! Opt-in contract challenges. Preserve the proof and testing protocols.
//! Nothing here calls a verifier or a test runner.
mod analysis;
mod examples;
mod options;
mod query;
mod report;
mod source;

use examples::{Evidence, Example};
use options::{HELP, Options, read};
use query::Search;
use report::{Mutation, Report};
use serde::Serialize;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use source::Subject;
use std::{ffi::OsString, time::Instant};
use verificable::{Precondition, Selected};

type Check<T> = Result<T, Problem>;

#[derive(Debug, Serialize)]
struct Problem {
    status: &'static str,
    reason: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    witness: Option<Value>,
}

impl Problem {
    fn new(status: &'static str, reason: impl Into<String>) -> Self {
        Self {
            status,
            reason: reason.into(),
            witness: None,
        }
    }

    fn input(reason: impl Into<String>) -> Self {
        Self::new("input_error", reason)
    }

    fn unsupported(reason: impl Into<String>) -> Self {
        Self::new("unsupported", reason)
    }

    fn unresolved(reason: &str) -> Self {
        // Unknown has no affirmative meaning. Keep the diagnostic from
        // scan, including when the checker never reached a search.
        if reason.contains("analysis limit") || reason.starts_with("no witness found") {
            Self::new("bounded", reason)
        } else {
            Self::unsupported(reason)
        }
    }
}

fn digest(source: &str) -> String {
    use std::fmt::Write;
    let mut hex = String::with_capacity(64);
    for byte in Sha256::digest(source.as_bytes()) {
        let _ = write!(hex, "{byte:02x}");
    }
    hex
}

fn supported(target: &Selected) -> Check<()> {
    match &target.precondition {
        Precondition::Absent | Precondition::Witness(_) => Ok(()),
        Precondition::Impossible(reason) => Err(Problem::new("impossible", reason)),
        Precondition::Unknown(reason) => Err(Problem::unresolved(reason)),
        Precondition::Panics { inputs, .. } => {
            let mut problem = Problem::new("panics", "The input condition can panic.");
            problem.witness = Some(query::assignments(inputs));
            Err(problem)
        }
    }
}

fn evaluate(
    search: &Search,
    source: &str,
    name: &str,
    before: &Subject<'_>,
    examples: &[Example],
    trial: &mut Mutation,
) -> Check<(&'static str, &'static str)> {
    search.remaining()?;
    let copy = trial.edit.apply(source);
    trial.source_sha256 = Some(digest(&copy));
    let invalid = || {
        Problem::new(
            "invalid_edit",
            "The edit did not preserve the selected scalar function.",
        )
    };
    let scan = verificable::scan(&copy, Some(name)).map_err(|_| invalid())?;
    search.remaining()?;
    let [target] = scan.targets.as_slice() else {
        return Err(invalid());
    };
    let after = Subject::read(&copy, target).map_err(|_| invalid())?;
    let post = trial.edit.contract == "ensures";
    if target.name != name
        || before.inputs != after.inputs
        || before.result != after.result
        || before.body != after.body
        || post && before.pre() != after.pre()
        || !post && before.post() != after.post()
    {
        return Err(invalid());
    }
    trial.precondition = scan.json()["targets"][0]["precondition"].take();
    if let Err(problem) = supported(target) {
        if problem.status == "impossible" {
            trial.evidence.compare(search, &after, examples, post)?;
        }
        return Err(problem);
    }
    if !scan.blockers.is_empty() {
        return Err(invalid());
    }
    trial.evidence.compare(search, &after, examples, post)?;
    if !post {
        // A newly admitted input may make postcondition arithmetic partial.
        let query = format!("({}) && ({})", after.pre(), after.post());
        search.ask(&after.variables(), &query)?;
    }
    trial.analysis = analysis::difference(before, &after, search, post)?;
    if trial.analysis["status"] == "equivalent" {
        if !trial.evidence.differences.is_empty() {
            return Err(Problem::unsupported(
                "Semantic analysis conflicts with the reviewed examples.",
            ));
        }
        return Ok((
            "equivalent",
            "The supported comparison found no possible difference.",
        ));
    }
    if !trial.evidence.differences.is_empty() {
        return Ok((
            "detected",
            "A reviewed example distinguishes the two contracts.",
        ));
    }
    if trial.evidence.comparisons == 0 {
        return Ok((
            "missing_oracle",
            "No applicable reviewed example for this edit.",
        ));
    }
    Ok((
        "survived",
        "A difference exists, but no reviewed example distinguished it. Review the clause.",
    ))
}

fn collect(options: Options, search: &Search, report: &mut Report) -> Check<()> {
    let source = read(&options.source, "Rust")?;
    report.source_sha256 = Some(digest(&source));
    report.function = options.function;
    let data = options
        .examples
        .as_ref()
        .map(|path| read(path, "examples"))
        .transpose()?;
    report.examples_sha256 = data.as_deref().map(digest);
    search.remaining()?;
    let scan =
        verificable::scan(&source, report.function.as_deref()).map_err(|error| match error {
            verificable::Error::Syntax(_) => Problem::input("Invalid Rust or contract syntax."),
            _ => Problem::unsupported("Cannot scan this Rust source."),
        })?;
    search.remaining()?;
    let mut inventory = scan.json();
    report.original = json!({
        "scope": inventory["scope"],
        "blockers": inventory["blockers"].take(),
        "excluded": inventory["excluded"].take(),
    });
    let [target] = scan.targets.as_slice() else {
        if scan.targets.is_empty() {
            return Err(Problem::unsupported(
                "No supported target matched the requested selection.",
            ));
        }
        if report.function.is_some() {
            return Err(Problem::unsupported(
                "The selected function depends on other functions.",
            ));
        }
        return Err(Problem::input(
            "Choose one independent function with --function NAME.",
        ));
    };
    report.function = Some(target.name.clone());
    report.original["precondition"] = inventory["targets"][0]["precondition"].take();
    supported(target)?;
    if !scan.blockers.is_empty() {
        return Err(Problem::unsupported("The original scan has blockers."));
    }
    let subject = Subject::read(&source, target)?;
    report.original["parameters"] = json!(subject.inputs);
    report.original["result"] = json!(subject.result);
    report.original["requires"] = json!(subject.requires.as_ref().map(|_| subject.pre()));
    report.original["ensures"] = json!(subject.post());
    let edits = subject.edits()?;
    report.planned = edits.len();
    let examples = data
        .as_deref()
        .map(|data| subject.observe(search, data))
        .transpose()?
        .unwrap_or_default();
    report.findings = examples.iter().map(|example| example.findings.len()).sum();
    report.original["examples"] = json!(examples);
    let checks = analysis::checks(&subject, search)?;
    report.original["checks"] = Value::Array(checks);
    for edit in edits {
        let mut trial = Mutation {
            edit,
            status: "",
            reason: String::new(),
            analysis: Value::Null,
            evidence: Evidence::default(),
            source_sha256: None,
            precondition: Value::Null,
        };
        match evaluate(
            search,
            &source,
            &target.name,
            &subject,
            &examples,
            &mut trial,
        ) {
            Ok((status, reason)) => {
                trial.status = status;
                trial.reason = reason.into();
            }
            Err(problem) => {
                trial.status = match problem.status {
                    "impossible" | "panics" => "invalid_edit",
                    other => other,
                };
                trial.analysis = json!(problem);
                trial.reason = problem.reason;
            }
        }
        report.mutations.push(trial);
        search.remaining()?;
    }
    Ok(())
}

pub(crate) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let json = args
        .iter()
        .take_while(|a| *a != "--")
        .any(|a| a == "--json");
    let start = Instant::now();
    let mut report = Report::default();
    let outcome = Options::parse(args).and_then(|options| {
        let search = Search {
            deadline: start + options.timeout,
        };
        collect(options, &search, &mut report)
    });
    report.print(outcome.err(), json)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expired_budget_cannot_report_a_survivor_or_a_success() {
        let temp = tempfile::tempdir().unwrap();
        let source = temp.path().join("subject.rs");
        std::fs::write(
            &source,
            "#[hax_lib::ensures(|r| r == x)] fn id(x: u8) -> u8 { x }",
        )
        .unwrap();
        let options = Options::parse(vec![source.into_os_string()]).unwrap();
        let mut report = Report::default();
        let search = Search {
            deadline: Instant::now(),
        };
        let error = collect(options, &search, &mut report).unwrap_err();
        assert_eq!(error.status, "timeout");
        assert!(report.mutations.is_empty());
        assert_eq!(report.print(Some(error), true).unwrap_err().0, 124);
    }
}
