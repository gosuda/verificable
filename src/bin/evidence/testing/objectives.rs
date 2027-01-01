//! The direct sampler reports one method. Discovery, retries of stored
//! examples and scoring have different populations within that method.
use super::{INVALID, Record, Result, Value, check, integer, json, label, list, string};
use std::collections::{BTreeMap, BTreeSet};
use verificable::testing::{distribution, multiple::MAX_FAILURES};

fn examples(row: &mut Record, data: &Value) -> Result<()> {
    for (name, key) in [
        ("replayed", "examples_replayed"),
        ("passed", "examples_passed"),
        ("same_failure", "examples_same_failure"),
        ("different_failure", "examples_different_failure"),
        ("stale", "examples_stale"),
        ("unreproduced", "examples_unreproduced"),
        ("saved", "examples_saved"),
        ("not_saved", "examples_not_saved"),
    ] {
        row.counts.insert(key, integer(&data[name])?);
    }
    let mut remaining = row.counts["examples_replayed"];
    for key in [
        "examples_passed",
        "examples_same_failure",
        "examples_different_failure",
        "examples_stale",
    ] {
        remaining = remaining.checked_sub(row.counts[key]).ok_or(INVALID)?;
    }
    check(
        remaining == 0
            && (row.status != "passed"
                || row.counts["examples_same_failure"] == 0
                    && row.counts["examples_different_failure"] == 0
                    && row.counts["examples_unreproduced"] == 0),
    )
}

// A prefix or explicitly unavailable token cannot supply a private replay.
fn complete(value: &Value) -> bool {
    value.as_object().is_some_and(|fields| {
        !fields
            .keys()
            .any(|k| k == "truncated" || k.ends_with("_truncated"))
    }) && value["input_encoding"] != "json-prefix"
        && value.get("replay_available").is_none_or(|v| v == true)
        && value.get("replay_unavailable").is_none()
}

fn observation(case: &Value, confirmed: bool, saved: bool) -> Result<&'static str> {
    let kind = label(
        &case["kind"],
        &[
            "function_panicked",
            "requires_panicked",
            "ensures_panicked",
            "ensures_violated",
        ],
    )?;
    check(
        complete(case)
            && case["method"] == "pbt"
            && case["reproduced"] == confirmed
            && case["shrunk"].is_boolean()
            && (confirmed && !saved || case["shrunk"] == false)
            && list(&case["order"])?.is_empty()
            && case["message"].is_string()
            && (kind != "ensures_violated" || case["message"] == "")
            && case
                .get("result")
                .is_some_and(|v| v.is_null() || kind.starts_with("ensures_") && v.is_string())
            && case["input"]
                .as_object()
                .is_some_and(|o| o.values().all(Value::is_string)),
    )?;
    Ok(kind)
}

// A confirmed guard panic uses an attempt but no admitted input. A stored
// observation uses neither. Only fresh body failures constrain scoring.
fn observations(row: &mut Record, report: &Value, target: &Value, private: bool) -> Result<u64> {
    let failures = list(&target["failures"])?;
    let primary = &target["failure"];
    check(
        failures.len() as u64 <= row.limits["max_failures"]
            && failures.first().unwrap_or(&Value::Null) == primary,
    )?;
    let mut history = BTreeSet::new();
    if let Some(tokens) = target.get("example_replays") {
        for token in list(tokens)? {
            check(history.insert(string(token)?))?;
        }
        check(!history.is_empty() && report.get("examples").is_some())?;
    }
    let prior = primary["replay"]
        .as_str()
        .is_some_and(|t| history.contains(t));
    check(report.get("failure_from_example") == prior.then_some(&Value::Bool(true)))?;
    if prior {
        row.reasons.insert("failure_from_example");
    }
    let mut seen = BTreeMap::new();
    let mut kinds = BTreeMap::new();
    let (mut guards, mut bodies) = (0, 0);
    for (group, subset) in [
        ("failures", "example_failures"),
        ("unstable", "example_unstable"),
        ("unconfirmed", "example_unconfirmed"),
    ] {
        let cases = list(&target[group])?;
        row.counts.insert(group, cases.len() as u64);
        let confirmed = group == "failures";
        let mut historical = 0;
        let mut payload = Vec::new();
        // The sampler appends history. A fresh candidate and one saved
        // retry can both be unstable on the same input and tape.
        for case in cases.iter().rev() {
            let replay = string(&case["replay"])?;
            let saved = history.remove(replay);
            let kind = observation(case, confirmed, saved)?;
            if let Some((other, stored)) = seen.insert(replay, (group, saved.then_some(case))) {
                check(
                    !confirmed
                        && other == group
                        && stored.is_some_and(|old| {
                            old["kind"] == kind && old["input"] == case["input"]
                        }),
                )?;
            }
            check(kind != "requires_panicked" || target["requires"] == true)?;
            if saved {
                historical += 1;
            } else if kind == "requires_panicked" {
                guards += 1;
            } else {
                bodies += 1;
            }
            if confirmed {
                *kinds.entry(kind).or_default() += 1;
                row.reasons.insert(kind);
            } else {
                row.reasons.insert(group);
                row.uncovered.insert("failure_reproduction");
            }
            if private {
                payload.push(json!({"kind":kind, "input":case["input"], "replay":replay,
                    "reproduced":confirmed, "from_example":saved}));
            }
        }
        if report.get("examples").is_some() {
            row.counts.insert(subset, historical);
        }
        if !payload.is_empty() {
            payload.reverse();
            row.private.get_or_insert_with(|| json!({}))[group] = payload.into();
        }
    }
    check(history.is_empty())?;
    for (kind, count) in kinds {
        row.counts.insert(kind, count);
    }
    check_budget(row, report, guards, bodies)?;
    Ok(bodies)
}

fn check_budget(row: &Record, report: &Value, guards: u64, bodies: u64) -> Result<()> {
    let n = &row.counts;
    if report.get("examples").is_some() {
        let candidates = n["examples_replayed"] - n["examples_passed"];
        let confirmed = candidates
            .checked_sub(n["examples_unreproduced"])
            .ok_or(INVALID)?;
        check(
            n["example_failures"] <= confirmed
                && n["example_unstable"] + n["example_unconfirmed"] <= n["examples_unreproduced"]
                && n["examples_saved"]
                    .checked_add(n["examples_not_saved"])
                    .is_some_and(|saved| saved <= n["failures"] - n["example_failures"]),
        )?;
    }
    let panics = n["attempts"]
        .checked_sub(n["inputs"])
        .and_then(|v| v.checked_sub(n["filtered"]))
        .and_then(|v| v.checked_sub(n["duplicates"]))
        .ok_or(INVALID)?;
    check(
        panics >= guards
            && (panics == 0 || guards > 0)
            && bodies <= n["inputs"]
            && n["unchecked"] == 0
            && match row.status {
                "passed" => no_observations(row) && row.target_status == Some("tested"),
                "failed" => n["failures"] > 0 && row.target_status == Some("failed"),
                "missing" => {
                    row.target_status == Some("incomplete")
                        && (n["failures"] == 0 || !report["error"].is_null())
                }
                "timeout" => row.target_status == Some("timeout"),
                _ => false,
            },
    )
}

fn no_observations(row: &Record) -> bool {
    ["failures", "unstable", "unconfirmed"]
        .iter()
        .all(|k| row.counts[k] == 0)
}

// Reuse the producer's integer threshold checks, including the distinction
// between an unfinished run and a completed run below its minimum.
fn distribution(row: &mut Record, data: &Value, exhaustive: bool) -> Result<()> {
    use distribution::{Requirement, Status, Summary, Unit, from_summary};
    let labels = list(&data["labels"])?;
    check(!labels.is_empty() && labels.len() <= distribution::MAX_LABELS)?;
    let undefined = integer(&data["undefined"])?;
    let mut summary = Summary {
        inputs: row.counts["inputs"],
        attempts: row.counts["attempts"],
        filtered: row.counts["filtered"],
        duplicates: row.counts["duplicates"],
        exhaustive,
        complete: data["complete"].as_bool().ok_or(INVALID)?,
        labels: Vec::new(),
    };
    row.ratio("distribution_undefined", undefined, summary.inputs)?;
    let mut requirements = Vec::new();
    for label in labels {
        let name = string(&label["label"])?;
        summary
            .labels
            .push((name.into(), integer(&label["count"])?));
        let requirement = Requirement {
            unit: Unit::Input,
            label: name.into(),
            min_count: integer(&label["min_count"])?,
            min_fraction: serde_json::from_value(label["min_fraction"].clone())
                .map_err(|_| INVALID)?,
        };
        if requirement.min_count != 0 || requirement.min_fraction.is_some() {
            requirements.push(requirement);
        }
    }
    let report = from_summary(summary, &requirements).map_err(|_| INVALID)?;
    let mut expected = report.json();
    expected["undefined"] = undefined.into();
    check(
        &expected == data
            && (row.status != "passed" || report.passed())
            && (!report.complete || undefined == 0 && no_observations(row)),
    )?;
    row.reasons.insert(match report.status {
        Status::Passed => "distribution_passed",
        Status::Unmet => "distribution_unmet",
        Status::Incomplete => "distribution_incomplete",
        _ => return Err(INVALID),
    });
    row.assumptions
        .insert(if report.mode == distribution::Mode::Exhaustive {
            "distribution_exhaustive"
        } else {
            "distribution_observed"
        });
    if !report.passed() {
        row.uncovered.insert("distribution");
    }
    let mut unmet = 0;
    for (i, label) in report.labels.iter().enumerate() {
        row.counts.label(i, "", label.count);
        row.denominators.label(i, "", label.total);
        if label.min_count != 0 {
            row.limits.label(i, "_min_count", label.min_count);
        }
        if let Some((n, d)) = label.min_fraction {
            row.limits.label(i, "_min_numerator", n);
            row.limits.label(i, "_min_denominator", d);
        }
        unmet += u64::from(label.status == Status::Unmet);
    }
    if report.complete {
        row.ratio("unmet_labels", unmet, requirements.len() as u64)?;
    }
    Ok(())
}

fn search(
    row: &mut Record,
    data: &Value,
    exhaustive: bool,
    bodies: u64,
    private: bool,
) -> Result<()> {
    let proposals = integer(&data["proposals"])?;
    let scored = integer(&data["scored"])?;
    let undefined = integer(&data["undefined"])?;
    let passing = scored.checked_add(undefined).ok_or(INVALID)?;
    let inputs = row.counts["inputs"];
    check(
        passing <= inputs - bodies
            && (bodies > 0 || passing == inputs)
            && (proposals == 0 || !exhaustive && scored > 0)
            && (row.status != "passed" || undefined == 0)
            && string(&data["expression"])?.len() <= 256,
    )?;
    row.ratio("search_proposals", proposals, row.counts["attempts"])?;
    row.ratio("search_scored", scored, passing)?;
    row.ratio("search_undefined", undefined, passing)?;
    if undefined > 0 || scored == 0 {
        row.uncovered.insert("search_score");
    }
    let best = data.get("best").ok_or(INVALID)?;
    if scored == 0 {
        return check(best.is_null());
    }
    let score = string(&best["score"])?;
    check(complete(best) && score.parse::<i128>().is_ok_and(|n| n.to_string() == score))?;
    let replay = string(&best["replay"])?;
    if private {
        row.private.get_or_insert_with(|| json!({}))["search_best"] =
            json!({"score":score, "replay":replay});
    }
    Ok(())
}

pub(super) fn adapt(
    report: &Value,
    path: &str,
    targets: &[Value],
    rows: &mut [Record],
    private: bool,
) -> Result<()> {
    let Some(limit) = report.get("max_failures") else {
        check(
            report.get("failure_from_example").is_none()
                && targets.iter().all(|t| {
                    [
                        "failures",
                        "unstable",
                        "unconfirmed",
                        "example_replays",
                        "distribution",
                        "search",
                    ]
                    .iter()
                    .all(|k| t.get(k).is_none())
                }),
        )?;
        // File-wide history has no per-target attribution.
        if let ([row], Some(data)) = (rows, report.get("examples"))
            && row.method == "pbt"
            && row.subject.boundary != "runtime"
        {
            examples(row, data)?;
        }
        return Ok(());
    };
    let ([target], [row]) = (targets, rows) else {
        return Err(INVALID);
    };
    let limit = integer(limit)?;
    check(
        path.is_empty()
            && report["scope"] == "function"
            && (1..=MAX_FAILURES as u64).contains(&limit)
            && report.get("code_coverage").is_none()
            && target.get("calls").is_none()
            && matches!(row.subject.mode, Some("panic_freedom" | "contracts")),
    )?;
    row.limits.insert("max_failures", limit);
    if row.status == "unsupported" {
        return check(
            ["failures", "unstable", "unconfirmed"]
                .iter()
                .all(|k| target[*k] == json!([]))
                && ["distribution", "search", "example_replays"]
                    .iter()
                    .all(|k| target.get(k).is_none())
                && report.get("failure_from_example").is_none(),
        );
    }
    let run = &target["methods"][0];
    check(
        row.method == "pbt"
            && [report, target, run].into_iter().all(complete)
            && ["orders", "waits", "dropped_waits"]
                .iter()
                .all(|k| run[*k].is_null()),
    )?;
    if let Some(data) = report.get("examples") {
        examples(row, data)?;
    }
    let bodies = observations(row, report, target, private)?;
    let exhaustive = run["exhaustive"] == true;
    if let Some(data) = target.get("distribution") {
        distribution(row, data, exhaustive)?;
    }
    if let Some(data) = target.get("search") {
        search(row, data, exhaustive, bodies, private)?;
    }
    Ok(())
}
