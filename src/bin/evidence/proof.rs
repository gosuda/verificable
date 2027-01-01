//! A file proof lists ordered, replayed declarations. A failed batch does
//! not attribute an open goal to every selected function.
use super::{Context, INVALID, Record, Result, check, integer, label, list, outcome, string};
use serde_json::Value;
use std::{collections::HashSet, fmt::Write};

// Vocabulary of the native replay trace in the supported file format.
const TACTICS: &[&str] = &[
    "grind",
    "omega",
    "simp_all",
    "simp_omega",
    "simp_grind",
    "simp_disch_omega",
    "split_ifs",
    "split_ifs_hyps",
    "split_clip_ifs",
    "guard_split",
    "clip_nlinarith",
    "nlinarith",
    "simp_nlinarith",
    "scalar_saturate",
];

pub(super) fn mode(value: &Value) -> Result<&'static str> {
    match value.as_str() {
        Some("contracts") => Ok("contracts"),
        Some("panic-freedom") => Ok("panic_freedom"),
        _ => Err(INVALID),
    }
}

// Check the naming convention as well as the internal correspondence fields.
// A module prefix in inventory is outside the standalone extraction.
pub(super) fn theorem(
    row: &mut Record,
    target: &Value,
    theorem: &Value,
    inventory: bool,
) -> Result<u64> {
    let name = string(&target["name"])?;
    let extracted = string(&theorem["name"])?
        .strip_prefix("subject.")
        .and_then(|s| s.strip_suffix(".spec.proof"))
        .ok_or(INVALID)?;
    let requires = target["requires"].as_bool().ok_or(INVALID)?;
    let pre = &target["precondition"];
    check(
        row.subject.edition.is_some_and(|e| e != "2018")
            && (!requires || row.subject.mode == Some("contracts"))
            && if requires {
                pre["status"] == "witness" && !list(&pre["inputs"])?.is_empty()
            } else {
                pre["status"] == "absent"
            },
    )?;
    let method = if inventory {
        check(theorem["replayed"] == true)?;
        theorem.get("method").ok_or(INVALID)?
    } else {
        check(
            target["extracted"] == extracted
                && theorem["target"] == name
                && theorem["mode"] == target["mode"]
                && theorem["precondition"] == *pre,
        )?;
        target.get("method").ok_or(INVALID)?
    };
    let links = &theorem["correspondence"];
    let source = format!("Verificable.Source.{extracted}");
    check(
        links["body"] == format!("{source}.body_eq")
            && links["post"] == format!("{source}.post_eq")
            && links["spec"] == format!("subject.{extracted}.spec.correspondence")
            && links.get("pre").is_some()
            && if requires {
                links["pre"] == format!("{source}.pre_eq")
            } else {
                links["pre"].is_null()
            },
    )?;
    let local = if method.is_null() {
        check(links.get("layout") == Some(&Value::Null))?;
        extracted.to_owned()
    } else {
        let (owner, function) = string(method)?.split_once('.').ok_or(INVALID)?;
        let mut expected = String::from("verificable_method_");
        for b in owner.bytes() {
            write!(expected, "{b:02x}").expect("write to string");
        }
        expected.push('_');
        expected.push_str(function);
        check(
            extracted
                .strip_prefix(&expected)
                .is_some_and(|s| s.bytes().all(|b| b == b'_'))
                && links["layout"] == format!("Verificable.Source.layout_{extracted}"),
        )?;
        format!("{owner}::{function}")
    };
    check(name == local || inventory && name.ends_with(&format!("::{local}")))?;
    let goals = integer(&theorem["goals"])?;
    check(theorem["closed_by"] == if goals == 0 { "hax_mvcgen" } else { "vrml" })?;
    for axiom in list(&theorem["axioms"])? {
        check(row.assumptions.insert(label(
            axiom,
            &["propext", "Classical.choice", "Quot.sound"],
        )?))?;
    }
    row.counts.insert("goals", goals);
    row.ratio("replayed", 1, 1)?;
    row.assumptions.insert("source_correspondence");
    row.uncovered.insert("running_service");
    Ok(goals)
}

pub(super) fn adapt(
    value: &Value,
    context: &Context,
    records: &mut Vec<Record>,
) -> Result<(u8, &'static str)> {
    let (code, status) = outcome(
        value,
        &[
            (0, "verified"),
            (1, "open_goals"),
            (2, "input_error"),
            (3, "tool_error"),
            (4, "partial"),
            (124, "timeout"),
        ],
    )?;
    let completed = matches!(code, 0 | 4);
    let source = context.standalone(&value["edition"])?;
    let targets = list(&value["targets"])?;
    let proofs = list(&value["theorems"])?;
    let excluded = list(&value["excluded"])?;
    let blockers = list(&value["blockers"])?;
    let scope = &value["scope"];
    let production_excluded = excluded.iter().any(|item| item["kind"] != "test-module");
    let error = &value["error"];
    check(
        value["verified"] == (code == 0)
            && value["file_verified"] == (code == 0 && scope == "file")
            && value["strict"].is_boolean()
            && value["excludes_debug"].is_boolean()
            && value.get("error").is_some()
            && match error["kind"].as_str() {
                None => code == 0 && error.is_null(),
                Some("open_goals") => code == 1,
                Some("usage" | "read" | "input" | "syntax") => code == 2,
                Some("partial") => code == 4,
                Some("timeout") => code == 124,
                _ => code == 3,
            }
            && integer(&value["replayed"])? == proofs.len() as u64
            && (!completed
                || !targets.is_empty()
                    && proofs.len() == targets.len()
                    && blockers.is_empty()
                    && (scope == "file" || value["strict"] == false)
                    && match scope.as_str() {
                        Some("partial") => code == 4 && production_excluded,
                        Some("file") => code == 0 && !production_excluded,
                        Some("function") => code == 0,
                        _ => false,
                    })
            && (completed || proofs.is_empty()),
    )?;
    if !completed {
        let mut row = Record::new("", "proof", status, source.clone());
        row.diagnostic(error)?;
        row.counts.insert("blockers", blockers.len() as u64);
        row.counts.insert("excluded", excluded.len() as u64);
        row.ratio("replayed", 0, targets.len() as u64)?;
        if code == 1 {
            let goals = &value["open_goals"];
            let origin = label(&goals["origin"], &["local", "dependency", "unknown"])?;
            let n = list(&goals["obligations"])?.len();
            check((n == 0) == (origin == "unknown"))?;
            row.reasons.insert(origin);
            if n > 0 {
                row.counts.insert("open_obligations", n as u64);
            }
        }
        records.push(row);
    }
    let mut names = HashSet::new();
    let mut remaining = list(&value["rungs"])?;
    for tactic in remaining {
        label(tactic, TACTICS)?;
    }
    for (i, target) in targets.iter().enumerate() {
        let subject = source.target(target, mode(&target["mode"])?)?;
        let mut row = Record::new(
            format!("/targets/{i}"),
            "proof",
            if completed { status } else { "inconclusive" },
            subject,
        );
        row.condition(target)?;
        if value["excludes_debug"] == true {
            row.uncovered.insert("debug_implementation");
        }
        if completed {
            check(target["mode"] == targets[0]["mode"] && names.insert(string(&target["name"])?))?;
            let n = usize::try_from(theorem(&mut row, target, &proofs[i], false)?)
                .map_err(|_| INVALID)?;
            remaining = remaining.get(n..).ok_or(INVALID)?;
        } else {
            row.reasons.insert(status);
            row.uncovered.insert("proof");
        }
        if scope != "file" {
            row.uncovered.insert("whole_file");
        }
        if !excluded.is_empty() {
            row.counts.insert("excluded", excluded.len() as u64);
            row.uncovered.insert("excluded_items");
        }
        records.push(row);
    }
    check(remaining.is_empty())?;
    Ok((code, status))
}
