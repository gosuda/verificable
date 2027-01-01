//! Inventory reports bind individual source digests to observed Cargo
//! settings. Proved rows still refer to standalone source projections.
use super::{
    Context, INVALID, Record, Result, Subject, check, digest, integer, label, list, outcome, proof,
    record::sha256, string,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

fn fingerprints(value: &Value, context: &mut Context) -> Result<()> {
    let mut settings = value["build"].clone();
    for key in [
        "requested_features",
        "all_features",
        "no_default_features",
        "rustc_inputs",
        "other_inputs",
    ] {
        settings
            .as_object_mut()
            .and_then(|s| s.remove(key))
            .ok_or(INVALID)?;
    }
    let ids = &value["fingerprints"];
    let mut sources = ids["sources"].clone();
    for hash in sources.as_object().ok_or(INVALID)?.values() {
        sha256(string(hash)?)?;
    }
    settings.sort_all_objects();
    sources.sort_all_objects();
    let build = digest(json!(["verificable.inventory.build.v1", settings]).to_string());
    let source = digest(json!(["verificable.inventory.source.v1", sources]).to_string());
    check(
        ids["source_sha256"] == source
            && ids["build_sha256"] == build
            && context.build_sha256.as_ref().is_none_or(|id| *id == build),
    )?;
    context.build_sha256 = Some(build);
    Ok(())
}

// A required name can occur under several cfgs. Only the one active row
// can satisfy it. The saved review may also report a changed header.
fn requirements(value: &Value, items: &[Value], records: &mut Vec<Record>) -> Result<bool> {
    let required = list(&value["required"])?;
    if required.is_empty() {
        check(value.get("required_met") == Some(&Value::Null))?;
        return Ok(true);
    }
    let mut by_name = HashMap::<&str, Vec<_>>::new();
    for item in items {
        let group = by_name.entry(string(&item["name"])?).or_default();
        if item["compilation"] != "excluded" {
            group.push(item);
        }
    }
    let mut names = HashSet::new();
    let mut met = true;
    for (i, pin) in required.iter().enumerate() {
        let name = string(&pin["name"])?;
        check(names.insert(name))?;
        let result = match by_name.get(name).map(Vec::as_slice) {
            None if value["inventory_complete"] == false => "unresolved",
            None => "missing",
            Some([]) => "excluded",
            Some([item]) if item["compilation"] == "unresolved" => "unresolved",
            Some([item]) if item["selected"] == false => "unsupported",
            Some([_]) if pin["status"] == "changed" => "changed",
            Some([item]) if item["proved"] == true => "proved",
            Some([_]) => "unverified",
            Some(_) => "ambiguous",
        };
        check(pin["status"] == result)?;
        met &= result == "proved";
        let mut subject = Subject::new("cargo_target");
        subject.target_id = Some(digest(name));
        records.push(Record::new(
            format!("/required/{i}"),
            "requirement",
            result,
            subject,
        ));
    }
    check(value["required_met"] == met)?;
    Ok(met)
}

pub(super) fn adapt(
    value: &Value,
    context: &mut Context,
    records: &mut Vec<Record>,
) -> Result<(u8, &'static str)> {
    let (code, status) = outcome(
        value,
        &[
            (0, "inventory"),
            (0, "proved"),
            (1, "open_goals"),
            (2, "input_error"),
            (3, "tool_error"),
            (4, "partial"),
            (8, "incomplete"),
            (8, "required_unverified"),
            (124, "timeout"),
        ],
    )?;
    let complete = value["inventory_complete"].as_bool().ok_or(INVALID)?;
    let items = list(&value["items"])?;
    let met = requirements(value, items, records)?;
    let mut summary = Record::new("", "inventory", status, Subject::new("cargo_target"));
    summary.uncovered.insert("whole_project");
    if !met {
        summary.uncovered.insert("required_targets");
    }
    check(value["project_verified"] == false && value["verified"] == (status == "proved"))?;
    if value.get("build") == Some(&Value::Null) {
        check(matches!(code, 2 | 3) && !complete && items.is_empty() && value["replayed"] == 0)?;
        summary.reasons.insert("see_local_record");
        records.push(summary);
        return Ok((code, status));
    }
    let edition = &value["build"]["edition"];
    let unresolved = list(&value["unresolved"])?.len() as u64;
    check(
        value["proof_scope"] == "standalone-source"
            && complete == (unresolved == 0)
            && edition.is_string(),
    )?;
    if complete {
        fingerprints(value, context)?;
        summary.fingerprint(&value["fingerprints"], "source_sha256")?;
    } else {
        check(value.get("fingerprints") == Some(&Value::Null))?;
    }
    let (mut compiled, mut excluded, mut unsupported, mut selected, mut proved) =
        (0u64, 0u64, 0u64, 0u64, 0u64);
    for (i, item) in items.iter().enumerate() {
        let file = string(&item["file"])?;
        let mut subject = Subject::file(Some(file), edition)?;
        if complete {
            subject.source_sha256 = Some(string(&value["fingerprints"]["sources"][file])?.into());
        }
        let result = label(
            &item["status"],
            &[
                "selected",
                "unresolved",
                "unsupported",
                "excluded",
                "proved",
                "unverified",
                "timeout",
                "tool_error",
                "open_goals",
            ],
        )?;
        let active = item["selected"].as_bool().ok_or(INVALID)?;
        check(
            item["proved"] == (result == "proved")
                && (result == "proved") == item["proof"].is_object()
                && match result {
                    "unresolved" => !complete && item["compilation"] == "unresolved",
                    "excluded" => item["compilation"] == "excluded",
                    _ => item["compilation"] == "compiled",
                }
                && active
                    == matches!(
                        result,
                        "selected"
                            | "proved"
                            | "unverified"
                            | "timeout"
                            | "tool_error"
                            | "open_goals"
                    ),
        )?;
        compiled += u64::from(item["compilation"] == "compiled");
        excluded += u64::from(item["compilation"] == "excluded");
        unsupported += u64::from(result == "unsupported");
        selected += u64::from(active);
        let mode = if active {
            proof::mode(&item["mode"])?
        } else {
            "inventory"
        };
        let mut row = Record::new(
            format!("/items/{i}"),
            if active { "proof" } else { "inventory" },
            result,
            subject.target(item, mode)?,
        );
        if active {
            row.condition(item)?;
        }
        if result == "proved" {
            proof::theorem(&mut row, item, &item["proof"], true)?;
            proved += 1;
        } else {
            row.uncovered.insert("proof");
        }
        records.push(row);
    }
    for (key, n) in [
        ("compiled", compiled),
        ("excluded", excluded),
        ("unsupported", unsupported),
        ("selected", selected),
        ("proved", proved),
        ("unresolved", unresolved),
    ] {
        check(value["summary"][key] == n)?;
        summary.counts.insert(key, n);
    }
    summary.ratio("proved", proved, compiled)?;
    check(
        integer(&value["replayed"])? == proved
            && (status == "proved") == (complete && met && compiled > 0 && compiled == proved)
            && (status != "inventory" || complete && proved == 0 && met),
    )?;
    if !complete {
        summary.uncovered.insert("unresolved_items");
    }
    records.push(summary);
    Ok((code, status))
}
