//! Project paths are compared as labels only. No report field is followed
//! as a path, passed to a shell or copied as an executable command.
// Share the evidence reader's size limits and duplicate-key checks.
#[path = "../../bin/evidence/input.rs"]
mod input;

use super::{
    Error, Saved, Selection, Target, digest, input_digest, invalid,
    store::{self, Case, Test},
};
use crate::testing::{Edition, Kind, dst::Replay, harness::choices, multiple::MAX_FAILURES};
use serde_json::Value;
use std::{
    collections::HashSet,
    path::{Component, Path},
};

const INVALID: &str = "invalid test report JSON";
type Result<T, E = &'static str> = std::result::Result<T, E>;

pub(super) fn bad_report() -> Error {
    invalid("expected one matching counterexample with complete replay data")
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, Error> {
    value[name].as_str().ok_or_else(bad_report)
}

fn list<'a>(value: &'a Value, name: &str) -> Result<&'a [Value], Error> {
    value[name]
        .as_array()
        .map(Vec::as_slice)
        .ok_or_else(bad_report)
}

fn failed(value: &Value) -> bool {
    value["exit_code"] == 7
        && value["status"] == "failed"
        && value["verified"] == false
        && value.get("error") == Some(&Value::Null)
}

pub(super) fn complete(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        !fields
            .keys()
            .any(|key| key == "truncated" || key.ends_with("_truncated"))
    }) && value.get("replay_unavailable").is_none()
        && value.get("replay_available").is_none_or(|v| v == true)
        && value["input_encoding"] != "json-prefix"
}

pub(super) fn file_kind(kind: &str) -> Option<Kind> {
    Kind::parse(kind).filter(|kind| {
        matches!(
            kind,
            Kind::EnsuresViolated
                | Kind::FunctionPanicked
                | Kind::RequiresPanicked
                | Kind::EnsuresPanicked
                | Kind::InvariantViolated
                | Kind::InvariantPanicked
        )
    })
}

pub(super) fn file_digests(failure: &Value) -> Result<(String, String), Error> {
    let kind = text(failure, "kind")?;
    if file_kind(kind).is_none()
        || !list(failure, "order")?.is_empty()
        || !failure
            .get("result")
            .is_some_and(|v| v.is_null() || v.is_string())
    {
        return Err(bad_report());
    }
    Ok((
        input_digest(&failure["input"]).ok_or_else(bad_report)?,
        digest(&(kind, text(failure, "message")?, &failure["result"])),
    ))
}

fn target<'a>(wanted: Selection<'_>, report: &'a Value) -> Result<(&'a Value, &'a Value), Error> {
    let project = report["scope"] == "project";
    let files = if project {
        list(report, "files")?
    } else if matches!(report["scope"].as_str(), Some("file" | "function")) {
        std::slice::from_ref(report)
    } else {
        return Err(bad_report());
    };
    let mut found = None;
    for file in files {
        for item in list(file, "targets")? {
            let matches = match wanted {
                Selection::File {
                    file: path,
                    function,
                    ..
                } => {
                    (!project || file["path"] == path)
                        && item["name"] == function
                        && item.get("dst").is_none()
                }
                Selection::Scenario { package, name } => {
                    project && item["name"] == name && item["dst"]["package"] == package
                }
            };
            if matches && found.replace((file, item)).is_some() {
                return Err(invalid("ambiguous corpus target"));
            }
        }
    }
    found.ok_or_else(bad_report)
}

fn file_failure(failure: &Value, confirmed: bool) -> Result<Kind, Error> {
    let kind = Kind::parse(text(failure, "kind")?).ok_or_else(bad_report)?;
    let result = failure.get("result").ok_or_else(bad_report)?;
    let valid = match kind {
        Kind::FunctionPanicked | Kind::RequiresPanicked => result.is_null(),
        Kind::EnsuresViolated
        | Kind::EnsuresPanicked
        | Kind::InvariantViolated
        | Kind::InvariantPanicked => result.is_null() || result.is_string(),
        _ => false,
    };
    if !valid
        || !complete(failure)
        || failure["method"] != "pbt"
        || failure["reproduced"] != confirmed
        || !failure["shrunk"].is_boolean()
        || !confirmed && failure["shrunk"] != false
        || !list(failure, "order")?.is_empty()
        || !failure["message"].is_string()
        || !failure["input"]
            .as_object()
            .is_some_and(|v| v.values().all(Value::is_string))
    {
        return Err(bad_report());
    }
    Ok(kind)
}

// A panic in requires consumes an attempt but never enters the function.
// The report omits the panic count, so recover it from the other counters.
fn check_counts(method: &Value, observations: u64, guards: u64) -> Result<(), Error> {
    let count = |key: &str| method[key].as_u64().ok_or_else(bad_report);
    let attempts = count("attempts")?;
    let inputs = count("inputs")?;
    let panics = ["inputs", "filtered", "duplicates"]
        .into_iter()
        .try_fold(attempts, |left, key| {
            left.checked_sub(count(key)?).ok_or_else(bad_report)
        })?;
    if !complete(method)
        || method["name"] != "pbt"
        || count("guided")? > attempts
        || method["unchecked"] != 0
        || !method["exhaustive"].is_boolean()
        || ["orders", "waits", "dropped_waits"]
            .iter()
            .any(|k| !method[*k].is_null())
        || panics < guards
        || (panics > 0 && guards == 0)
        || inputs < observations - guards
    {
        return Err(bad_report());
    }
    Ok(())
}

// Only observations contributed by saved inputs can be absent from the
// generator's counters. A stored tape that a new sample found as well
// contributes its fresh witness, just once.
fn example_replays<'a>(
    report: &Value,
    item: &'a Value,
    failures: &[Value],
) -> Result<HashSet<&'a str>, Error> {
    let mut replays = HashSet::new();
    if item.get("example_replays").is_some() {
        for token in list(item, "example_replays")? {
            if !replays.insert(token.as_str().ok_or_else(bad_report)?) {
                return Err(bad_report());
            }
        }
        if replays.is_empty() {
            return Err(bad_report());
        }
    }
    let primary = failures.first().ok_or_else(bad_report)?;
    let prior = replays.contains(text(primary, "replay")?);
    if report.get("failure_from_example") != prior.then_some(&Value::Bool(true)) {
        return Err(bad_report());
    }
    if replays.is_empty() {
        return Ok(replays);
    }
    let count = |key: &str| report["examples"][key].as_u64().ok_or_else(bad_report);
    let candidates = count("replayed")?
        .checked_sub(count("passed")?)
        .ok_or_else(bad_report)?;
    let remaining = ["same_failure", "different_failure", "stale"]
        .into_iter()
        .try_fold(candidates, |n, k| {
            n.checked_sub(count(k)?).ok_or_else(bad_report)
        })?;
    let unverified = count("unreproduced")?;
    let confirmed = failures
        .iter()
        .filter(|f| f["replay"].as_str().is_some_and(|s| replays.contains(s)))
        .count() as u64;
    if remaining != 0
        || unverified > candidates
        || confirmed > candidates - unverified
        || (replays.len() as u64).saturating_sub(confirmed) > unverified
    {
        return Err(bad_report());
    }
    Ok(replays)
}

// Validate the whole list before choosing a row. The other two lists are
// observations only, even when a run also contains confirmed failures.
fn multiple<'a>(
    report: &Value,
    item: &'a Value,
    number: Option<usize>,
) -> Result<&'a Value, Error> {
    let failures = list(item, "failures")?;
    let limit = report["max_failures"].as_u64().ok_or_else(bad_report)?;
    let [method] = list(item, "methods")? else {
        return Err(bad_report());
    };
    if report["scope"] != "function"
        || report.get("files").is_some()
        || report["file_verified"] != false
        || !report["seed"].is_u64()
        || text(report, "version")?.is_empty()
        || list(report, "targets")?.len() != 1
        || report.get("code_coverage").is_some()
        || item.get("code_coverage").is_some()
        || item.get("calls").is_some()
        || item.get("dst").is_some()
        || !list(item, "missing")?.is_empty()
        || !matches!(list(item, "classes")?, [c] if c == "loop" || c == "other")
        || failures.is_empty()
        || failures.len() as u64 > limit
        || limit > MAX_FAILURES as u64
    {
        return Err(bad_report());
    }
    let function = text(item, "name")?;
    let mut seen = HashSet::new();
    let mut replays = example_replays(report, item, failures)?;
    let mut fresh = 0;
    let mut guards = 0;
    for (rows, confirmed) in [
        (failures, true),
        (list(item, "unstable")?, false),
        (list(item, "unconfirmed")?, false),
    ] {
        for row in rows {
            let replay = text(row, "replay")?;
            let saved = replays.remove(replay);
            if saved && row["shrunk"] != false {
                return Err(bad_report());
            }
            fresh += u64::from(!saved);
            match file_failure(row, confirmed)? {
                Kind::RequiresPanicked if item["requires"] == true => guards += u64::from(!saved),
                Kind::FunctionPanicked | Kind::EnsuresPanicked => {}
                Kind::EnsuresViolated if row["message"] == "" => {}
                _ => return Err(bad_report()),
            }
            let token = store::arguments(function, replay)?;
            if replay.len() > 24_000
                || !seen.insert(replay)
                || !choices::decode(token).is_some_and(|words| choices::encode(&words) == token)
            {
                return Err(bad_report());
            }
        }
    }
    if !replays.is_empty() {
        return Err(bad_report());
    }
    check_counts(method, fresh, guards)?;
    let primary = &item["failure"];
    match number {
        Some(n) if failures.first() == Some(primary) => {
            failures.get(n.checked_sub(1).ok_or_else(bad_report)?)
        }
        // Target::save also accepts a caller-promoted confirmed witness.
        None if failures.contains(primary) => Some(primary),
        _ => None,
    }
    .ok_or_else(bad_report)
}

impl Target<'_> {
    /// Import a CLI report, optionally selecting a one-based confirmed failure.
    #[doc(hidden)]
    pub fn save_report(
        &self,
        directory: impl AsRef<Path>,
        path: &str,
        number: Option<usize>,
    ) -> Result<Saved, Error> {
        // Corpus imports always use a regular file, even if it is named "-".
        let path = if path == "-" { "./-" } else { path };
        let bytes = input::read(path.as_ref(), 16 * 1024 * 1024)
            .map_err(|_| invalid("expected a regular UTF-8 test report of at most 16 MiB"))?;
        let report = input::parse(&bytes).map_err(invalid)?;
        let number = number.or_else(|| report.get("max_failures").map(|_| 1));
        let case = select_report(self.0, &report, number)?;
        store::save(directory.as_ref(), case)
    }
}

pub(super) fn select(wanted: Selection<'_>, json: &str) -> Result<Case, Error> {
    let report = input::parse(json.as_bytes()).map_err(invalid)?;
    select_report(wanted, &report, None)
}

fn select_report(
    wanted: Selection<'_>,
    report: &Value,
    number: Option<usize>,
) -> Result<Case, Error> {
    let (file, item) = target(wanted, report)?;
    let primary = &item["failure"];
    let method = text(primary, "method")?;
    let edition = text(file, "edition")?;
    let mut methods = list(item, "methods")?
        .iter()
        .filter(|m| m["name"] == method);
    if !failed(report)
        || !failed(file)
        || item["status"] != "failed"
        || ![report, file, item, primary].into_iter().all(complete)
        || text(primary, "replay")?.is_empty()
        || Edition::named(edition).is_none()
        || !methods.next().is_some_and(|m| m["status"] == "failed")
        || methods.next().is_some()
    {
        return Err(bad_report());
    }
    let failure = if number.is_some()
        || file.get("max_failures").is_some()
        || ["failures", "unstable", "unconfirmed"]
            .iter()
            .any(|k| item.get(k).is_some())
    {
        multiple(report, item, number)?
    } else {
        if matches!(wanted, Selection::File { .. }) {
            file_failure(primary, true)?;
        }
        primary
    };
    let replay = text(failure, "replay")?;
    match wanted {
        Selection::File {
            file,
            function,
            edition: expected,
        } => {
            if file.is_empty()
                || !Path::new(file)
                    .components()
                    .all(|c| matches!(c, Component::Normal(_)))
            {
                return Err(invalid("use a package-relative file name"));
            }
            if edition != expected.as_str() {
                return Err(invalid("Rust edition does not match the selected report"));
            }
            let classes = list(item, "classes")?;
            if method != "pbt" || classes.iter().any(|c| c == "unsafe") {
                return Err(invalid(
                    "file regressions support safe, single-call PBT failures",
                ));
            }
            let (observations, failure) = file_digests(failure)?;
            let test = Test::File {
                file: file.into(),
                function: function.into(),
                edition: edition.into(),
                property: text(item, "property")?.into(),
                requires: item["requires"].as_bool().ok_or_else(bad_report)?,
                asynchronous: classes.iter().any(|c| c == "async"),
            };
            Ok(Case {
                test,
                replay: replay.into(),
                observations,
                failure,
            })
        }
        Selection::Scenario { package, name } => {
            let dst = &item["dst"];
            let bad = &dst["failure"];
            let record = Replay::decode(replay)?;
            let real = crate::testing::dst::input_only(&record.engine);
            let reason = text(bad, "reason")?;
            let input = if bad["input_encoding"] == "json-text" {
                text(bad, "input")?.to_owned()
            } else {
                bad["input"].to_string()
            };
            if dst["protocol"] != 1
                || dst["name"] != name
                || dst["status"] != "failed"
                || dst["engine"] != record.engine
                || dst["seed"] != record.seed
                || !dst["inputs"].as_u64().is_some_and(|n| n > 0)
                || !dst["failures"].as_u64().is_some_and(|n| n > 0)
                || item["property"] != record.engine
                || record.package != package
                || record.name != name
                || method
                    != if record.engine == "tokio" {
                        "pbt"
                    } else {
                        "dst"
                    }
                || failure["input"]["case"] != input
                || failure["message"] != reason
                || bad["replay"] != replay
                || !complete(dst)
                || !complete(bad)
                || !record.matches(bad)
                || real && ["paths", "samples", "steps"].iter().any(|k| dst[*k] != 0)
                || (real || record.engine == "sim")
                    && (dst["schedule_controlled"] != !real
                        || dst["replay_mode"]
                            != if real {
                                "input_only"
                            } else {
                                "controlled_path"
                            })
            {
                return Err(bad_report());
            }
            Ok(Case {
                test: Test::Scenario {
                    package: package.into(),
                    name: name.into(),
                    edition: edition.into(),
                    engine: record.engine,
                },
                replay: replay.into(),
                observations: digest(&(&bad["trace"], &bad["states"])),
                failure: digest(&reason),
            })
        }
    }
}
