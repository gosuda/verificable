//! Project paths are compared as labels only. No report field is followed
//! as a path, passed to a shell or copied as an executable command.
use super::{
    Error, Selection, digest, input_digest, invalid,
    store::{Case, Test},
};
use crate::testing::{Edition, Kind, dst::Replay};
use serde_json::{Value, json};
use std::path::{Component, Path};

pub(super) fn bad_report() -> Error {
    invalid("expected one matching counterexample with complete replay data")
}

fn text<'a>(value: &'a Value, name: &str) -> Result<&'a str, Error> {
    value[name].as_str().ok_or_else(bad_report)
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
        || failure["order"] != json!([])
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
        report["files"]
            .as_array()
            .ok_or_else(bad_report)?
            .as_slice()
    } else if matches!(report["scope"].as_str(), Some("file" | "function")) {
        std::slice::from_ref(report)
    } else {
        return Err(bad_report());
    };
    let mut found = None;
    for file in files {
        for item in file["targets"].as_array().ok_or_else(bad_report)? {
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

pub(super) fn select(wanted: Selection<'_>, json: &str) -> Result<Case, Error> {
    let report: Value =
        serde_json::from_str(json).map_err(|_| invalid("invalid test report JSON"))?;
    let (file, item) = target(wanted, &report)?;
    let failure = &item["failure"];
    let method = text(failure, "method")?;
    let replay = text(failure, "replay")?;
    let edition = text(file, "edition")?;
    let mut methods = item["methods"]
        .as_array()
        .ok_or_else(bad_report)?
        .iter()
        .filter(|m| m["name"] == method);
    if !failed(&report)
        || !failed(file)
        || item["status"] != "failed"
        || ![&report, file, item, failure].into_iter().all(complete)
        || replay.is_empty()
        || Edition::named(edition).is_none()
        || !methods.next().is_some_and(|m| m["status"] == "failed")
        || methods.next().is_some()
    {
        return Err(bad_report());
    }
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
            let classes = item["classes"].as_array().ok_or_else(bad_report)?;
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
