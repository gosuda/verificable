//! Keep the original Cargo outcome independent from any extra observers.
//! Never treat a listing, score, preview or regression suggestion as a proof.
mod faults;
pub(super) use faults::fault;

use super::{
    Context, INVALID, Record, Result, Subject, check, integer, label, list, outcome, string,
};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashSet};
use verificable::testing::Kind;

fn site(value: &Value, boundary: &'static str) -> Result<Subject> {
    let mut subject = Subject::file(Some(string(&value["file"])?), &Value::Null)?;
    subject.boundary = boundary;
    subject.line = Some(integer(&value["line"])?);
    check(subject.line != Some(0))?;
    if let Some(id) = value.get("id") {
        let id = string(id)?;
        super::record::sha256(id)?;
        subject.target_id = Some(id.to_owned());
    }
    Ok(subject)
}

fn cause(row: &mut Record, value: &Value) -> Result<()> {
    if let Some(reason) = value.get("cause") {
        row.reasons.insert(label(
            reason,
            &["disk_full", "offline_dependency", "lockfile", "unknown"],
        )?);
    }
    Ok(())
}

fn trials(row: &mut Record, value: &Value) -> Result<()> {
    let tests = integer(&value["tests"])?;
    let names = list(&value["failed_tests"])?;
    check(names.iter().all(|name| string(name).is_ok()))?;
    let failed = names.len() as u64;
    row.ratio("failed_tests", failed, tests)?;
    row.counts.insert("tests", tests);
    match row.status {
        "caught" | "failed" => check(failed > 0)?,
        "missed" | "passed" => check(tests > 0 && failed == 0)?,
        _ => {
            row.reasons.insert("see_local_record");
        }
    }
    cause(row, value)
}

fn observers(edit: &Value, row: &Record, private: bool, records: &mut Vec<Record>) -> Result<bool> {
    let mut complete = true;
    for key in ["pbt", "lean"] {
        let Some(observer) = edit.get(key) else {
            continue;
        };
        let baseline = &observer["baseline"];
        let changed = observer.get("changed").ok_or(INVALID)?;
        check(
            matches!(row.status, "caught" | "missed")
                && (baseline["status"] == "passed") == changed.is_object()
                && (changed.is_object() || changed.is_null()),
        )?;
        for field in ["edition", "seed"] {
            check(
                baseline[field].is_null()
                    || changed[field].is_null()
                    || baseline[field] == changed[field],
            )?;
        }
        for stage in ["baseline", "changed"] {
            let data = &observer[stage];
            let status = if stage == "changed" && data.is_null() {
                "not_run"
            } else {
                label(
                    &data["status"],
                    &[
                        "passed",
                        "caught",
                        "failed",
                        "unproven",
                        "incomplete",
                        "unsupported",
                        "error",
                        "timeout",
                    ],
                )?
            };
            complete &= if stage == "baseline" {
                status == "passed"
            } else {
                matches!(status, "caught" | "passed")
            };
            let mut subject = row.subject.clone();
            subject.mode = match data["property"].as_str() {
                Some("contracts") => Some("contracts"),
                Some("panic-freedom" | "panic_freedom") => Some("panic_freedom"),
                None if data["property"].is_null() => None,
                _ => return Err(INVALID),
            };
            if !data["edition"].is_null() {
                subject.edition = Some(label(&data["edition"], &["2018", "2021", "2024"])?);
            }
            let method = if key == "lean" {
                "mutation_recheck"
            } else {
                "mutation_pbt"
            };
            let mut extra = Record::new(
                format!("{}/{key}/{stage}", row.pointer),
                method,
                status,
                subject,
            );
            for metric in ["inputs", "replayed"] {
                if data.get(metric).is_some() {
                    extra.metrics(data, &[metric])?;
                }
            }
            if status == "passed" {
                check(if key == "lean" {
                    data["replayed"] == 1 && data["review_required"] != true
                } else {
                    integer(&data["inputs"])? > 0
                })?;
            }
            if status == "caught" {
                check(key == "pbt" && stage == "changed" && data["reproduced"] == true)?;
            }
            if let Some(reason) = data.get("failure_kind") {
                let kind = Kind::ALL
                    .iter()
                    .find(|k| *reason == k.as_str())
                    .ok_or(INVALID)?;
                extra.reasons.insert(kind.as_str());
            }
            extra.uncovered.insert("proof");
            if data["review_required"] == true {
                extra.reasons.insert("review_required");
            }
            if data["reproduced"] == false {
                extra.uncovered.insert("failure_reproduction");
            }
            if !data["reason"].is_null() {
                extra.reasons.insert("see_local_record");
            }
            records.push(extra);
        }
    }
    if let Some(suggestion) = edit.get("suggestion") {
        let status = label(
            &suggestion["status"],
            &["confirmed", "incomplete", "unavailable"],
        )?;
        let mut proposal = Record::new(
            format!("{}/suggestion", row.pointer),
            "suggestion",
            status,
            row.subject.clone(),
        );
        if status == "confirmed" {
            check(
                row.status == "missed"
                    && suggestion["basis"]["file"] == edit["file"]
                    && suggestion["input"].as_object().is_some_and(|input| {
                        !input.is_empty() && input.values().all(Value::is_string)
                    })
                    && integer(&suggestion["original_inputs"])? > 0
                    && suggestion["original_passes"] == 2
                    && suggestion["mutant_failures"] == 2,
            )?;
            proposal.metrics(
                suggestion,
                &["original_inputs", "original_passes", "mutant_failures"],
            )?;
            proposal.uncovered.insert("independent_review");
            if private {
                proposal.private = Some(json!({"input":suggestion["input"]}));
            }
        }
        records.push(proposal);
    }
    Ok(complete)
}

pub(super) fn mutation(
    value: &Value,
    path: &str,
    context: &mut Context,
    private: bool,
    records: &mut Vec<Record>,
) -> Result<(u8, &'static str)> {
    let (code, status) = outcome(
        value,
        &[
            (0, "caught"),
            (0, "listed"),
            (2, "input_error"),
            (3, "tool_error"),
            (7, "missed"),
            (8, "empty"),
            (8, "unstable_baseline"),
            (8, "baseline_failed"),
            (8, "incomplete"),
            (124, "timeout"),
        ],
    )?;
    check(
        value["schema"] == "verificable.mutate.v1"
            && value["command"] == "mutate"
            && value["verified"] == false
            && value["file_verified"] == false,
    )?;
    if !value["backend"].is_null() {
        check(value["backend"] == "cargo-mutants 27.1.0")?;
        context.tool("cargo-mutants", "27.1.0")?;
    }
    context.limit("limit", &value["selection"]["limit"])?;
    let mut summary = Record::new(path, "mutation", status, Subject::new("campaign"));
    summary.exit_code = Some(code);
    summary.uncovered.insert("proof");
    cause(&mut summary, value)?;
    let totals = &value["summary"];
    summary.metrics(
        totals,
        &[
            "discovered",
            "selected",
            "attempted",
            "outside_selection",
            "skipped",
        ],
    )?;
    let edits = list(&value["mutants"])?;
    let skipped = list(&value["skipped"])?;
    let discovered = summary.counts["discovered"];
    let selected = edits.len() as u64;
    check(
        selected == summary.counts["selected"]
            && (discovered == 0 || value["backend"] == "cargo-mutants 27.1.0")
            && (value["error"].is_null() || matches!(code, 2 | 3 | 124))
            && skipped.len() as u64 == summary.counts["skipped"]
            && discovered.checked_sub(selected + skipped.len() as u64)
                == Some(summary.counts["outside_selection"]),
    )?;
    summary.ratio("selected", selected, discovered)?;
    if !skipped.is_empty() {
        summary.uncovered.insert("unsupported_edits");
    }
    if summary.counts["outside_selection"] > 0 {
        summary.uncovered.insert("outside_selection");
    }
    let baseline = &value["baseline"];
    if !baseline.is_null() {
        let result = label(
            &baseline["status"],
            &[
                "passed", "failed", "empty", "unviable", "error", "timeout", "unstable",
            ],
        )?;
        let mut row = Record::new(
            format!("{path}/baseline"),
            "baseline",
            result,
            Subject::new("cargo"),
        );
        trials(&mut row, baseline)?;
        records.push(row);
    }
    let mut ids = HashSet::new();
    let mut counts = BTreeMap::new();
    let mut complete = true;
    for (i, edit) in edits.iter().enumerate() {
        let result = label(
            &edit["status"],
            &[
                "caught", "missed", "unviable", "timeout", "unstable", "error", "not_run",
            ],
        )?;
        *counts.entry(result).or_insert(0u64) += 1;
        check(
            ids.insert(string(&edit["id"])?)
                && (result == "not_run") == (i as u64 >= summary.counts["attempted"])
                && (result == "not_run" || baseline["status"] == "passed")
                && (!matches!(result, "caught" | "missed") || edit["tests"] == baseline["tests"]),
        )?;
        let mut row = Record::new(
            format!("{path}/mutants/{i}"),
            "mutation",
            result,
            site(edit, "edit")?,
        );
        trials(&mut row, edit)?;
        complete &= observers(edit, &row, private, records)?;
        records.push(row);
    }
    for (i, edit) in skipped.iter().enumerate() {
        let mut row = Record::new(
            format!("{path}/skipped/{i}"),
            "mutation",
            "unsupported",
            site(edit, "edit")?,
        );
        row.reasons.insert("see_local_record");
        records.push(row);
    }
    for key in [
        "caught", "missed", "unviable", "timeout", "unstable", "error", "not_run",
    ] {
        let count = counts.get(key).copied().unwrap_or(0);
        check(totals[key] == count)?;
        summary.counts.insert(key, count);
    }
    let caught = summary.counts["caught"];
    let missed = summary.counts["missed"];
    let viable = caught + missed;
    check(summary.counts["attempted"] == selected - summary.counts["not_run"])?;
    summary.ratio("attempted", selected - summary.counts["not_run"], selected)?;
    summary.ratio("caught", caught, viable)?;
    summary.ratio("missed", missed, viable)?;
    if viable == 0 {
        check(totals.get("score") == Some(&Value::Null))?;
    } else {
        let score = totals["score"].as_f64().ok_or(INVALID)?;
        check((score - caught as f64 / viable as f64).abs() <= f64::EPSILON)?;
    }
    check(match status {
        "listed" => baseline.is_null() && summary.counts["attempted"] == 0,
        "caught" => {
            caught > 0
                && caught == selected
                && complete
                && value["error"].is_null()
                && (value["comparison"].is_null()
                    || integer(&value["comparison"]["comparable"])? > 0)
        }
        "missed" => missed > 0 && summary.counts["timeout"] == 0 && summary.counts["error"] == 0,
        "incomplete" => {
            missed == 0 && summary.counts["timeout"] == 0 && summary.counts["error"] == 0
        }
        "empty" => edits.is_empty(),
        "unstable_baseline" => baseline["status"] == "unstable",
        "baseline_failed" => baseline["status"] != "passed" && !baseline.is_null(),
        _ => true,
    })?;
    records.push(summary);
    Ok((code, status))
}
