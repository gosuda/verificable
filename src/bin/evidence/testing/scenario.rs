//! A seed or a failing input does not imply a recorded schedule. Model and
//! threads protocol 1 predate explicit mode fields. Require them on newer engines.
use super::{INVALID, Record, Replay, Result, Value, check, integer, json, label, string};

pub(super) fn adapt(row: &mut Record, target: &Value, engine: &str, private: bool) -> Result<()> {
    let Some(dst) = target.get("dst") else {
        check(matches!(row.status, "missing" | "timeout" | "skipped"))?;
        row.uncovered.insert("scenario_receipt");
        return Ok(());
    };
    let controlled = !matches!(engine, "tokio" | "turmoil");
    let mode = if controlled {
        "controlled_path"
    } else {
        "input_only"
    };
    let legacy = matches!(engine, "threads" | "model");
    check(
        dst["protocol"] == 1
            && dst["name"] == target["name"]
            && dst["engine"] == engine
            && dst["package"].as_str().is_some_and(|s| !s.is_empty())
            && (legacy
                && dst.get("replay_mode").is_none()
                && dst.get("schedule_controlled").is_none()
                || dst["schedule_controlled"] == controlled && dst["replay_mode"] == mode),
    )?;
    let inputs = row.counts["inputs"];
    let draws = integer(&dst["attempts"])?;
    let rejected = integer(&dst["rejected"])?;
    let duplicates = integer(&dst["duplicates"])?;
    let valid = draws
        .checked_sub(rejected)
        .and_then(|n| n.checked_sub(duplicates))
        .ok_or(INVALID)?;
    row.metrics(dst, &["paths", "samples", "steps", "failures", "probes"])?;
    let aborted = dst["interrupted"].as_bool().ok_or(INVALID)?;
    let exhausted = dst["exhausted"].as_bool().ok_or(INVALID)?;
    let paths = row.counts["paths"];
    let failures = row.counts["failures"];
    let samples = row.counts["samples"];
    let steps = row.counts["steps"];
    let failure = &dst["failure"];
    let outer = &target["failure"];
    let generation = &dst["generation"];
    check(
        dst["inputs"] == inputs
            && dst["seed"].is_u64()
            && generation == &target["generation"]
            && target["requires"] == !generation.is_null()
            && (!generation.is_null() || rejected == 0 && row.counts["probes"] == 0)
            && inputs <= valid
            && row.counts["filtered"] == rejected
            && row.counts["duplicates"] == duplicates
            && samples <= paths
            && dst.get("failure").is_some()
            && (failures == 0) == failure.is_null()
            && outer.is_null() == failure.is_null()
            && (failures == 0 || inputs > 0)
            && aborted == dst["interruption"].is_string()
            && (if controlled {
                inputs <= paths && failures <= paths
            } else {
                paths == 0 && steps == 0 && failures <= 1
            }),
    )?;
    if controlled {
        row.ratio("failures", failures, paths)?;
        row.ratio("samples", samples, paths)?;
        if dst.get("seeded_samples").is_some() || dst.get("seeded_starts").is_some() {
            let seeded = integer(&dst["seeded_samples"])?;
            let starts = integer(&dst["seeded_starts"])?;
            check(
                seeded <= samples
                    && starts <= paths
                    && starts <= seeded.saturating_add(u64::from(aborted)),
            )?;
            row.ratio("seeded_samples", seeded, starts)?;
        }
    } else {
        check(dst.get("seeded_samples").is_none() && dst.get("seeded_starts").is_none())?;
        row.ratio("failures", failures, inputs)?;
        row.uncovered.insert("schedule");
    }
    let status = label(
        &dst["status"],
        &[
            "passed",
            "sampled",
            "failed",
            "not_reproduced",
            "empty",
            "exhausted",
            "interrupted",
            "error",
            "incomplete",
        ],
    )?;
    if engine == "turmoil" {
        check(matches!(status, "sampled" | "failed" | "incomplete"))?;
    }
    let (expected, method) = match status {
        "passed" | "sampled"
            if inputs > 0
                && inputs == valid
                && !aborted
                && !exhausted
                && (!controlled || steps > 0)
                && (status != "passed" || controlled && samples == 0) =>
        {
            ("tested", "passed")
        }
        "failed" if failures > 0 => ("failed", "failed"),
        "not_reproduced" if !controlled && dst["replay_outcome"] == "passed" => {
            ("incomplete", "missing")
        }
        "empty" | "error" => ("incomplete", "missing"),
        "incomplete" if engine == "turmoil" => ("incomplete", "missing"),
        "exhausted" if exhausted => ("incomplete", "missing"),
        "interrupted" if aborted => ("incomplete", "missing"),
        _ => return Err(INVALID),
    };
    check(
        row.target_status == Some(expected)
            && row.status == method
            && (matches!(status, "failed" | "error") || (status == "interrupted") == aborted)
            && if status == "error" {
                dst["error"].is_string()
            } else {
                dst.get("error") == Some(&Value::Null) && (failures == 0 || status == "failed")
            },
    )?;
    row.reasons.insert(status);
    if aborted {
        let why = label(
            &dst["interruption"],
            &["Budget", "StepLimit", "PathLimit", "Blocked", "External"],
        )
        .unwrap_or("interrupted");
        row.reasons.insert(why);
        row.uncovered.insert("remaining_paths");
    }
    if exhausted {
        row.uncovered.insert("input_budget");
    }
    if samples > 0 {
        row.uncovered.insert("untried_paths");
    }
    let reproduced = if failure.is_null() {
        None
    } else {
        Some(failure["reproduced"].as_bool().ok_or(INVALID)?)
    };
    let outcome = match dst["replay_outcome"].as_str() {
        Some("passed") if !controlled && expected == "incomplete" && failures == 0 => {
            Some("passed")
        }
        Some("different_failure")
            if !controlled && reproduced == Some(false) && status == "failed" =>
        {
            Some("different_failure")
        }
        Some("same_failure") if reproduced == Some(true) && status == "failed" => {
            Some("same_failure")
        }
        None if dst["replay_outcome"].is_null() && reproduced != Some(true) => None,
        None if legacy && reproduced == Some(true) => Some("same_failure"),
        _ => return Err(INVALID),
    };
    if outcome.is_some() {
        check(
            inputs == 1
                && draws == 1
                && row.counts["attempts"] == 0
                && row.counts["probes"] == 0
                && paths == u64::from(controlled)
                && samples == 0
                && !aborted
                && !exhausted,
        )?;
    } else {
        check(draws.checked_add(row.counts["probes"]) == Some(row.counts["attempts"]))?;
    }
    if !controlled {
        check(
            ["trace", "states", "schedule_seed", "path_seed"]
                .iter()
                .all(|key| failure[*key].is_null())
                && (outer.is_null() || outer["order"].as_array().is_some_and(Vec::is_empty))
                && (failure["choices"].is_null() || failure["choices"] == ""),
        )?;
    }
    let available = failure["replay"].as_str().is_some_and(|s| !s.is_empty());
    if failures > 0 {
        check(
            failure.get("input").is_some()
                && (failure["replay"].is_null() || available)
                && ["trace", "states"]
                    .iter()
                    .all(|key| failure[*key].is_null() || failure[*key].is_string())
                && (failure["input_encoding"].is_null()
                    || matches!(
                        failure["input_encoding"].as_str(),
                        Some("json-text" | "json-prefix")
                    ) && failure["input"].is_string())
                && failure["replay"] == outer["replay"]
                && failure["reproduced"] == outer["reproduced"]
                && [failure, outer]
                    .iter()
                    .all(|v| v.get("replay_available").is_none_or(|a| *a == available)),
        )?;
        if !available {
            row.uncovered.insert("replay_token");
        }
        for flag in ["details_truncated", "choices_truncated", "input_truncated"] {
            if failure[flag] == true {
                check(!available || flag == "details_truncated")?;
                row.uncovered.insert(flag);
            }
        }
        if private {
            row.private = Some(
                json!({"input": failure["input"], "replay":failure["replay"],
                "trace":failure["trace"], "states":failure["states"], "input_encoding":failure["input_encoding"]}),
            );
        }
    }
    let shown = |key: &str| {
        controlled && string(&failure[key]).is_ok_and(|s| !matches!(s.trim(), "" | "[]"))
    };
    row.replay = Some(Replay {
        mode,
        schedule_controlled: controlled,
        decisions: shown("trace"),
        observations: shown("states"),
        available,
        reproduced,
        outcome,
    });
    Ok(())
}
