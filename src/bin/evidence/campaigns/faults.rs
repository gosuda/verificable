//! Observation, reachability and a confirmed injection are different facts.
//! A timeout can leave the last attempted fault at the front of remaining.
use super::{
    Record, Result, Subject, Value, cause, check, integer, label, list, outcome, site, string,
};
use crate::evidence::INVALID;
use std::collections::{HashMap, HashSet};

pub(in crate::evidence) fn fault(
    value: &Value,
    path: &str,
    records: &mut Vec<Record>,
) -> Result<(u8, &'static str)> {
    let (code, status) = outcome(
        value,
        &[
            (0, "preview"),
            (2, "input_error"),
            (3, "error"),
            (6, "tested"),
            (7, "failed"),
            (8, "incomplete"),
            (124, "timeout"),
        ],
    )?;
    let mut summary = Record::new(path, "fault", status, Subject::new("campaign"));
    summary.exit_code = Some(code);
    summary.uncovered.insert("proof");
    cause(&mut summary, value)?;
    let totals = &value["summary"];
    summary.metrics(
        totals,
        &[
            "found",
            "eligible",
            "held",
            "selected",
            "reached",
            "tested",
            "planned",
            "attempted",
            "interrupted",
            "injected",
            "passed",
            "failed",
            "not_reached",
            "incomplete",
            "remaining",
            "unobserved",
        ],
    )?;
    summary.metrics(value, &["original_tests"])?;
    let sites = list(&value["sites"])?;
    let observations = list(&value["observations"])?;
    let attempts = list(&value["attempts"])?;
    let remaining = list(&value["remaining"])?;
    let unseen = list(&value["unobserved"])?;
    let preview = code == 0;
    let timed_out = value["timed_out"].as_bool().ok_or(INVALID)?;
    let resume = &value["resume"];
    if !resume.is_null() {
        check(resume["schema"] == 1 && resume["checkpointed"].is_boolean())?;
        summary.fingerprint(resume, "workspace_sha256")?;
        summary.fingerprint(resume, "scope_sha256")?;
        if !resume["inventory_sha256"].is_null() {
            summary.fingerprint(resume, "inventory_sha256")?;
        }
        summary.ratio(
            "restored_attempts",
            integer(&resume["restored_attempts"])?,
            attempts.len() as u64,
        )?;
    }
    let n = |key: &str| summary.counts[key];
    check(
        n("found") == sites.len() as u64
            && n("found").checked_sub(n("held")) == Some(n("eligible"))
            && n("selected") <= n("eligible")
            && totals["discovered"] == n("eligible")
            && n("attempted") == attempts.len() as u64
            && n("remaining") == remaining.len() as u64
            && n("unobserved") == unseen.len() as u64
            && n("selected") >= observations.len() as u64
            && (timed_out == (code == 124) || code == 7)
            && (observations.is_empty() || n("original_tests") > 0),
    )?;
    let mut by_id = HashMap::new();
    let mut pending = HashSet::new();
    for (i, item) in sites.iter().enumerate() {
        let id = string(&item["id"])?;
        let subject = site(item, "fault_site")?;
        check(
            by_id
                .insert(
                    id,
                    (subject.clone(), item["write"].as_bool().ok_or(INVALID)?),
                )
                .is_none(),
        )?;
        if item.get("reason") == Some(&Value::Null) {
            pending.insert(id);
            if !preview {
                continue;
            }
        }
        let state = if item["reason"].is_null() {
            "not_run"
        } else {
            "unsupported"
        };
        let mut row = Record::new(format!("{path}/sites/{i}"), "fault_site", state, subject);
        if state == "unsupported" {
            row.reasons.insert("see_local_record");
        }
        records.push(row);
    }
    check(n("eligible") == pending.len() as u64)?;
    let mut observed = HashMap::new();
    let (mut reached, mut not_reached, mut incomplete) = (0, 0, 0);
    for (i, item) in observations.iter().enumerate() {
        let id = string(&item["id"])?;
        check(pending.remove(id))?;
        let result = label(
            &item["status"],
            &[
                "observed",
                "operation_error",
                "not_reached",
                "unstable",
                "unviable",
                "baseline_changed",
            ],
        )?;
        let calls = integer(&item["calls"])?;
        let good = integer(&item["successful"])?;
        check(
            (result == "observed") == (good > 0)
                && (result == "operation_error" || good > 0) == (calls > 0),
        )?;
        let mut row = Record::new(
            format!("{path}/observations/{i}"),
            "fault_observation",
            result,
            by_id[id].0.clone(),
        );
        row.fingerprint(item, "calls_sha256")?;
        row.ratio("successful", good, calls)?;
        row.counts.insert("calls", calls);
        if result == "observed" {
            observed.insert(id, calls);
        } else {
            row.uncovered.insert("injection");
            incomplete += 1;
        }
        not_reached += u64::from(result == "not_reached");
        reached += u64::from(calls > 0);
        records.push(row);
    }
    check(reached == n("reached") && not_reached == n("not_reached"))?;
    for (i, item) in unseen.iter().enumerate() {
        let id = string(item)?;
        check(pending.remove(id))?;
        records.push(Record::new(
            format!("{path}/unobserved/{i}"),
            "fault_site",
            "not_run",
            by_id[id].0.clone(),
        ));
    }
    check(pending.is_empty() || preview || matches!(code, 2 | 3 | 124) && observations.is_empty())?;
    let mut tested = HashSet::new();
    let mut plans = HashSet::new();
    let mut retry = None;
    let (mut passed, mut failed, mut stopped) = (0, 0, 0);
    for (key, items) in [("attempts", attempts), ("remaining", remaining)] {
        for (i, item) in items.iter().enumerate() {
            let id = string(&item["id"])?;
            let calls = observed.get(id).ok_or(INVALID)?;
            let nth = integer(&item["nth"])?;
            let action = label(&item["action"], &["fail", "lose-response", "partial-write"])?;
            let (source, write) = &by_id[id];
            let mut subject = source.clone();
            subject.mode = Some(action);
            let prefix = item.get("prefix_bytes").map(integer).transpose()?;
            check(
                nth > 0
                    && nth <= *calls
                    && if action == "partial-write" {
                        *write && prefix.is_some_and(|bytes| bytes > 0)
                    } else {
                        prefix.is_none()
                    },
            )?;
            let plan = (id, nth, action, prefix);
            let result = if key == "remaining" {
                if i == 0
                    && let Some(previous) = retry
                {
                    check(previous == plan)?;
                }
                "not_run"
            } else {
                label(
                    &item["status"],
                    &[
                        "passed",
                        "failed",
                        "interrupted",
                        "unstable",
                        "unviable",
                        "inventory_changed",
                        "unconfirmed",
                    ],
                )?
            };
            if result == "interrupted" {
                check(i + 1 == attempts.len() && !remaining.is_empty())?;
                stopped += 1;
                retry = Some(plan);
            } else {
                check(plans.insert(plan))?;
            }
            if matches!(result, "passed" | "failed") {
                tested.insert(id);
                passed += u64::from(result == "passed");
                failed += u64::from(result == "failed");
                check(
                    (result == "failed")
                        == item
                            .get("failed_tests")
                            .is_some_and(|v| v.as_array().is_some_and(|a| !a.is_empty())),
                )?;
            } else if result != "not_run" {
                incomplete += 1;
            }
            let mut row = Record::new(format!("{path}/{key}/{i}"), "fault", result, subject);
            row.ratio("nth", nth, *calls)?;
            if let Some(bytes) = prefix {
                row.counts.insert("prefix_bytes", bytes);
            }
            records.push(row);
        }
    }
    check(
        n("passed") == passed
            && n("failed") == failed
            && n("injected") == passed + failed
            && n("tested") == tested.len() as u64
            && n("interrupted") == stopped
            && n("planned") == plans.len() as u64
            && n("incomplete") >= incomplete,
    )?;
    check(match code {
        0 => {
            observations.is_empty()
                && attempts.is_empty()
                && unseen.is_empty()
                && n("selected") == 0
        }
        6 => {
            passed > 0
                && failed == 0
                && n("incomplete") == 0
                && remaining.is_empty()
                && unseen.is_empty()
                && n("tested") == n("eligible")
        }
        7 => failed > 0,
        8 | 124 => failed == 0,
        _ => true,
    })?;
    if timed_out {
        summary.reasons.insert("timeout");
    }
    let counts = summary.counts.clone();
    for (key, total) in [
        ("eligible", "found"),
        ("selected", "eligible"),
        ("tested", "eligible"),
        ("reached", "eligible"),
        ("injected", "planned"),
        ("passed", "injected"),
        ("failed", "injected"),
    ] {
        summary.ratio(key, counts[key], counts[total])?;
    }
    if counts["held"] > 0 {
        summary.uncovered.insert("unsupported_sites");
    }
    if counts["unobserved"] > 0 {
        summary.uncovered.insert("unobserved_sites");
    }
    if counts["remaining"] > 0 {
        summary.uncovered.insert("pending_injections");
    }
    records.push(summary);
    Ok((code, status))
}
