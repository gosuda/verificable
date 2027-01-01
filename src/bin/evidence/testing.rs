//! Preserve both the target's result and each method it needed. A native
//! counterexample can coexist with a later timeout or tool failure.
mod objectives;
mod scenario;

use super::{
    Context, INVALID, Record, Result, Subject, check, integer, label, list, outcome,
    record::Replay, string,
};
use serde_json::{Value, json};
use verificable::testing::{Class, Kind, MethodStatus, Status};

pub(super) const OUTCOMES: &[(u8, &str)] = &[
    (0, "verified"),
    (1, "open_goals"),
    (2, "input_error"),
    (3, "tool_error"),
    (6, "tested"),
    (7, "failed"),
    (8, "incomplete"),
    (124, "timeout"),
];

fn coverage(value: &Value, path: &str, subject: &Subject, records: &mut Vec<Record>) -> Result<()> {
    let Some(data) = value.get("code_coverage") else {
        return Ok(());
    };
    let status = label(
        &data["status"],
        &["measured", "incomplete", "unavailable", "not_run"],
    )?;
    let mut row = Record::new(
        format!("{path}/code_coverage"),
        "coverage",
        status,
        subject.clone(),
    );
    // A file or project can retain totals for the measured subset even
    // when another target prevented complete coverage collection.
    let measured = status == "measured" || status == "incomplete" && !data["lines"].is_null();
    if status == "incomplete" {
        row.uncovered.insert("unmeasured_targets");
    }
    if !data["reason"].is_null() {
        row.reasons.insert("see_local_record");
    }
    for key in ["lines", "regions"] {
        if measured {
            let covered = integer(&data[key]["covered"])?;
            let total = integer(&data[key]["total"])?;
            row.ratio(key, covered, total)?;
            if covered < total {
                row.uncovered.insert(key);
            }
        } else {
            check(data.get(key) == Some(&Value::Null))?;
            row.uncovered.insert(key);
        }
    }
    records.push(row);
    Ok(())
}

fn methods(target: &Value, property: &str, runs: &[Value]) -> Result<()> {
    let mut expected = Vec::new();
    let classes = list(&target["classes"])?;
    if matches!(property, "model" | "sim" | "threads" | "tokio" | "turmoil") {
        check(classes.is_empty())?;
        expected.push(if property == "tokio" { "pbt" } else { "dst" });
    } else {
        check(target.get("dst").is_none())?;
        for name in classes {
            let class = Class::ALL
                .iter()
                .find(|c| name == c.as_str())
                .ok_or(INVALID)?;
            for method in class.methods() {
                if !expected.contains(&method.as_str()) {
                    expected.push(method.as_str());
                }
            }
        }
    }
    check(
        expected.len() == runs.len()
            && expected
                .iter()
                .zip(runs)
                .all(|(name, run)| run["name"] == *name),
    )?;
    let missing = runs
        .iter()
        .filter(|m| m["status"] == "missing" || m["status"] == "timeout");
    check(
        missing
            .map(|m| &m["name"])
            .eq(list(&target["missing"])?.iter()),
    )
}

fn run_record(row: &mut Record, run: &Value, target: &Value, private: bool) -> Result<()> {
    row.metrics(
        run,
        &[
            "inputs",
            "attempts",
            "duplicates",
            "filtered",
            "guided",
            "unchecked",
        ],
    )?;
    let attempts = row.counts["attempts"];
    let inputs = row.counts["inputs"];
    if attempts > 0 {
        row.ratio("inputs", inputs, attempts)?;
    }
    check(row.counts["duplicates"] <= attempts && row.counts["guided"] <= attempts)?;
    if !target["generation"].is_null() {
        let generation = label(&target["generation"], &["direct", "partial", "filter"])?;
        row.assumptions.insert(match generation {
            "direct" => "direct_generation",
            "partial" => "partially_guided_generation",
            _ => "filtered_generation",
        });
    }
    if !run["orders"].is_null() {
        row.metrics(run, &["orders"])?;
    }
    if !run["waits"].is_null() || !run["dropped_waits"].is_null() {
        row.ratio(
            "dropped_waits",
            integer(&run["dropped_waits"])?,
            integer(&run["waits"])?,
        )?;
    }
    if !target["max_length"].is_null() {
        row.limits
            .insert("max_length", integer(&target["max_length"])?);
    }
    if row.counts["unchecked"] > 0 {
        row.uncovered.insert("unchecked_inputs");
    }
    if !run["exhaustive"].as_bool().ok_or(INVALID)? {
        row.uncovered.insert("untried_inputs");
    }
    if row.status == "passed" {
        check(inputs > 0)?;
    }
    if row.status == "not_applicable" {
        check(matches!(row.method, "schedules" | "cancellation"))?;
    }
    if !run["reason"].is_null() {
        row.reasons.insert("see_local_record");
    }
    if let Some(calls) = target.get("calls") {
        let sites = list(calls)?;
        let mut visited = 0;
        for call in sites {
            visited += u64::from(integer(&call["visits"])? > 0);
        }
        row.ratio("visited_calls", visited, sites.len() as u64)?;
        if visited < sites.len() as u64 {
            row.uncovered.insert("unreached_calls");
        }
    }
    row.uncovered.insert("proof");
    let failure = &target["failure"];
    if failure["method"] == row.method {
        let kind = Kind::ALL
            .iter()
            .find(|k| failure["kind"] == k.as_str())
            .ok_or(INVALID)?;
        row.reasons.insert(kind.as_str());
        let reproduced = failure["reproduced"].as_bool().ok_or(INVALID)?;
        if !reproduced {
            row.uncovered.insert("failure_reproduction");
        }
        if matches!(row.subject.mode, Some("contracts" | "panic_freedom")) {
            let controlled = matches!(row.method, "schedules" | "cancellation");
            let order = list(&failure["order"])?;
            check(
                (row.status == "failed"
                    || target["failures"].is_array()
                        && matches!(row.status, "missing" | "timeout"))
                    && failure["input"]
                        .as_object()
                        .is_some_and(|o| o.values().all(Value::is_string))
                    && failure["replay"].is_string()
                    && order
                        .iter()
                        .all(|item| item.as_u64().is_some_and(|n| n > 0)),
            )?;
            if private {
                row.private = Some(
                    json!({"input":failure["input"],"replay":failure["replay"],"order":failure["order"]}),
                );
            }
            row.replay = Some(Replay {
                mode: if controlled {
                    "controlled_path"
                } else {
                    "input_only"
                },
                schedule_controlled: controlled,
                decisions: controlled && !order.is_empty(),
                observations: false,
                available: failure["replay"] != "",
                reproduced: Some(reproduced),
                outcome: None,
            });
        }
    }
    Ok(())
}

fn target_records(
    target: &Value,
    path: &str,
    file: &Subject,
    group: Option<&str>,
    private: bool,
    records: &mut Vec<Record>,
) -> Result<()> {
    let status = Status::ALL
        .iter()
        .find(|s| target["status"] == s.as_str())
        .ok_or(INVALID)?
        .as_str();
    let property = label(
        &target["property"],
        &[
            "contracts",
            "panic_freedom",
            "model",
            "threads",
            "sim",
            "tokio",
            "turmoil",
        ],
    )?;
    let scenario = !matches!(property, "contracts" | "panic_freedom");
    let mut subject = file.target(target, property)?;
    let runs = list(&target["methods"])?;
    methods(target, property, runs)?;
    check(target.get("failure").is_some())?;
    let failure = &target["failure"];
    if !failure.is_null() {
        check(
            matches!(status, "failed" | "timeout" | "incomplete")
                && runs.iter().any(|r| r["name"] == failure["method"]),
        )?;
    }
    if status == "failed" {
        check(!failure.is_null())?;
    }
    if status == "tested" {
        check(
            !runs.is_empty()
                && runs
                    .iter()
                    .all(|r| r["status"] == "passed" || r["status"] == "not_applicable")
                && runs.iter().any(|r| r["status"] == "passed"),
        )?;
    }
    if let Some(method) = group {
        check(match method {
            "simulation" => scenario,
            "proof" => runs.is_empty() && status != "unsupported",
            "property" => {
                !scenario && (!runs.is_empty() || matches!(status, "unsupported" | "timeout"))
            }
            _ => false,
        })?;
    }
    if scenario {
        subject.boundary = if matches!(property, "tokio" | "turmoil") {
            "runtime"
        } else {
            "simulation"
        };
    }
    if runs.is_empty() {
        check(!matches!(status, "failed" | "tested"))?;
        let method = if status == "unsupported" || group == Some("property") {
            "test"
        } else {
            "proof_summary"
        };
        let mut row = Record::new(path, method, status, subject.clone());
        row.condition(target)?;
        if status == "verified" {
            check(
                matches!(file.edition, Some("2021" | "2024"))
                    && matches!(
                        target["precondition"]["status"].as_str(),
                        Some("absent" | "witness")
                    ),
            )?;
            row.uncovered.extend(["theorem_details", "running_service"]);
        } else {
            row.uncovered.insert("proof");
        }
        if !target["reason"].is_null() {
            row.reasons.insert("see_local_record");
        }
        records.push(row);
    } else {
        check(matches!(
            status,
            "failed" | "tested" | "timeout" | "incomplete"
        ))?;
        for (i, run) in runs.iter().enumerate() {
            let method = label(
                &run["name"],
                &["pbt", "dst", "miri", "schedules", "cancellation"],
            )?;
            let result = MethodStatus::ALL
                .iter()
                .find(|s| run["status"] == s.as_str())
                .ok_or(INVALID)?
                .as_str();
            let mut row = Record::new(
                format!("{path}/methods/{i}"),
                method,
                result,
                subject.clone(),
            );
            row.target_status = Some(status);
            row.condition(target)?;
            run_record(&mut row, run, target, private)?;
            if scenario {
                scenario::adapt(&mut row, target, property, private)?;
            }
            if !list(&target["notes"])?.is_empty() {
                row.assumptions.insert("see_local_notes");
            }
            records.push(row);
        }
    }
    coverage(target, path, &subject, records)
}

pub(super) fn file(
    value: &Value,
    path: &str,
    source: Subject,
    group: Option<&str>,
    private: bool,
    records: &mut Vec<Record>,
) -> Result<Option<(u8, &'static str)>> {
    check(super::command(value)? == "test")?;
    let targets = list(&value["targets"])?;
    let empty = value["status"] == "empty" && value.get("exit_code") == Some(&Value::Null);
    let (code, status) = if empty {
        (8, "empty")
    } else {
        outcome(value, OUTCOMES)?
    };
    let error = &value["error"];
    check(
        value.get("error").is_some()
            && value["verified"] == (code == 0)
            && value["file_verified"].is_boolean()
            && (value["file_verified"] == false || code == 0 && value["scope"] == "file"),
    )?;
    if empty {
        check(!path.is_empty() && group.is_none() && targets.is_empty() && error.is_null())?;
    } else if error.is_null() || error["kind"] == "open_goals" {
        let any = |s: &str| targets.iter().any(|t| t["status"] == s);
        check(error.is_null() || any("open_goals"))?;
        let expected = if any("timeout") {
            124
        } else if targets.iter().all(|t| t["status"] == "unsupported") {
            if path.is_empty() || group.is_some() {
                2
            } else {
                8
            }
        } else if any("failed") {
            7
        } else if any("open_goals") {
            1
        } else if any("incomplete") || any("unsupported") || any("proof_required") {
            8
        } else if any("tested") {
            6
        } else {
            0
        };
        check(code == expected)?;
    } else {
        check(match error["kind"].as_str() {
            Some("timeout") => code == 124,
            Some("input" | "syntax" | "usage" | "read") => code == 2,
            _ => code == 3,
        })?;
    }
    if !targets.is_empty() {
        check(
            source.edition.is_some()
                && value["seed"].is_u64()
                && matches!(
                    value["scope"].as_str(),
                    Some("function" | "partial" | "file")
                ),
        )?;
    }
    if targets.is_empty() || !error.is_null() || !path.is_empty() {
        let mut row = Record::new(path, "test", status, source.clone());
        row.exit_code = (!empty).then_some(code);
        row.diagnostic(error)?;
        row.counts.insert("targets", targets.len() as u64);
        if value["file_verified"] == false {
            row.uncovered.insert("whole_file");
        }
        records.push(row);
    }
    let first = records.len();
    for (i, target) in targets.iter().enumerate() {
        target_records(
            target,
            &format!("{path}/targets/{i}"),
            &source,
            group,
            private,
            records,
        )?;
    }
    objectives::adapt(value, path, targets, &mut records[first..], private)?;
    coverage(value, path, &source, records)?;
    Ok((!empty).then_some((code, status)))
}

pub(super) fn adapt(
    value: &Value,
    context: &Context,
    private: bool,
    records: &mut Vec<Record>,
) -> Result<(u8, &'static str)> {
    let (code, status) = outcome(value, OUTCOMES)?;
    if value["scope"] != "project" {
        check(value.get("files").is_none())?;
        return file(
            value,
            "",
            context.standalone(&value["edition"])?,
            None,
            private,
            records,
        )?
        .ok_or(INVALID);
    }
    check(
        value["verified"] == (code == 0)
            && value.get("error").is_some()
            && value.get("targets").is_none()
            && value.get("max_failures").is_none()
            && value.get("failure_from_example").is_none(),
    )?;
    let priority = [124, 3, 2, 7, 1, 8, 6, 0];
    let mut selected = Vec::new();
    for (i, part) in list(&value["files"])?.iter().enumerate() {
        check(part["version"] == value["version"])?;
        let source = Subject::file(Some(string(&part["path"])?), &part["edition"])?;
        if let Some((code, _)) = file(part, &format!("/files/{i}"), source, None, private, records)?
        {
            selected.push(code);
        }
    }
    let project = Subject::new("project");
    if value["error"].is_null() {
        check(priority.into_iter().find(|c| selected.contains(c)) == Some(code))?;
    } else {
        check(matches!(code, 2 | 3 | 124))?;
        let mut row = Record::new("", "test", status, project.clone());
        row.diagnostic(&value["error"])?;
        records.push(row);
    }
    coverage(value, "", &project, records)?;
    Ok((code, status))
}
