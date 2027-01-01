//! The combined command has its own exit precedence. Preserve each method's
//! code, including a timeout or a skipped campaign under an overall failure.
use super::{
    Context, INVALID, Record, Result, Subject, campaigns, check, integer, list, outcome, string,
    testing,
};
use serde_json::Value;

const METHODS: [&str; 5] = ["proof", "property", "simulation", "fault", "mutation"];

// Same units as check. A test target can have several methods, and an
// interrupted fault attempt may also be pending. Never sum projected rows.
fn tally(name: &str, value: &Value) -> Result<[u64; 4]> {
    let mut counts = [0; 4];
    let evidence = list(&value["evidence"])?;
    if matches!(name, "mutation" | "fault") {
        let Some(item) = evidence.first() else {
            if matches!(value["exit_code"].as_u64(), Some(2 | 3 | 124)) && value["incomplete"] == 1
            {
                counts[2] = 1;
            }
            return Ok(counts);
        };
        check(evidence.len() == 1)?;
        let sum = |keys: &[&str]| {
            keys.iter().try_fold(0u64, |n, key| {
                n.checked_add(integer(&item["summary"][key])?)
                    .ok_or(INVALID)
            })
        };
        counts = if name == "fault" {
            [
                sum(&["passed"])?,
                sum(&["failed"])?,
                sum(&["incomplete"])?,
                sum(&["held", "remaining", "unobserved"])?,
            ]
        } else {
            [
                sum(&["caught"])?,
                sum(&["missed"])?,
                sum(&["unviable", "error", "unstable", "timeout"])?,
                sum(&["not_run", "skipped", "outside_selection"])?,
            ]
        };
        if matches!(item["exit_code"].as_u64(), Some(2 | 3)) {
            counts[2] = counts[2].max(1);
        }
        return Ok(counts);
    }
    let [passed, failed, incomplete, skipped] = &mut counts;
    for file in evidence {
        if file["status"] == "skipped" {
            *skipped += 1;
            continue;
        }
        let Some(targets) = file["targets"].as_array().filter(|v| !v.is_empty()) else {
            *incomplete += 1;
            continue;
        };
        for target in targets {
            match target["status"].as_str() {
                Some("verified") if name == "proof" => *passed += 1,
                Some("tested") if name != "proof" => *passed += 1,
                Some("failed") => *failed += 1,
                Some("timeout") if target["failure"]["reproduced"] == true => *failed += 1,
                Some("unsupported") => *skipped += 1,
                Some("proof_required")
                    if file["error"].is_null()
                        || name == "proof" && file["error"]["kind"] == "launch" =>
                {
                    *skipped += 1
                }
                _ => *incomplete += 1,
            }
        }
    }
    Ok(counts)
}

fn summary(row: &mut Record, value: &Value, name: &str) -> Result<()> {
    row.metrics(value, &["passed", "failed", "incomplete", "skipped"])?;
    let mut counts = [0u64; 4];
    let mut total = 0;
    for (n, key) in counts
        .iter_mut()
        .zip(["passed", "failed", "incomplete", "skipped"])
    {
        *n = row.counts[key];
        total = u64::checked_add(total, *n).ok_or(INVALID)?;
    }
    check(counts == tally(name, value)?)?;
    if name != "fault" {
        row.ratio("passed", counts[0], total)?;
    }
    if !list(&value["reasons"])?.is_empty() {
        row.reasons.insert("see_local_record");
    }
    if value["timed_out"].as_bool().ok_or(INVALID)? {
        row.reasons.insert("timeout");
    }
    if counts[3] != 0 {
        row.uncovered.insert("skipped_targets");
    }
    if matches!(row.status, "verified" | "tested" | "caught") {
        check(
            counts[0] > 0
                && counts[0] == total
                && value["timed_out"] == false
                && !list(&value["evidence"])?.is_empty(),
        )?;
    }
    check(
        (counts[1] > 0) == (row.status == "failed")
            && (row.status != "verified" || name == "proof")
            && (row.status != "caught" || name == "mutation")
            && (row.status != "tested" || !matches!(name, "mutation" | "proof"))
            && (row.status != "skipped" || counts[..3] == [0, 0, 0]),
    )
}

fn part(
    item: &Value,
    path: &str,
    name: &str,
    private: bool,
    records: &mut Vec<Record>,
) -> Result<()> {
    if item.get("targets").is_some() {
        let source = Subject::file(Some(string(&item["path"])?), &item["edition"])?;
        testing::file(item, path, source, Some(name), private, records)?;
    } else {
        let mut subject = Subject::new("workspace");
        subject.mode = Some(METHODS.into_iter().find(|n| *n == name).ok_or(INVALID)?);
        let status = if item["status"] == "skipped" {
            "skipped"
        } else {
            "inconclusive"
        };
        let mut row = Record::new(path, "check", status, subject);
        if status == "skipped" {
            row.subject.file_id = Some(super::digest(string(&item["path"])?));
            row.uncovered.insert("undiscovered_source");
        } else {
            check(item["error"].is_object())?;
            row.diagnostic(&item["error"])?;
        }
        records.push(row);
    }
    Ok(())
}

pub(super) fn adapt(
    value: &Value,
    context: &mut Context,
    private: bool,
    records: &mut Vec<Record>,
) -> Result<(u8, &'static str)> {
    let (code, status) = outcome(value, testing::OUTCOMES)?;
    check(value["verified"] == false && value["file_verified"] == false && code != 0)?;
    if code == 2 && value.get("methods").is_none() {
        check(value["error"].is_string())?;
        records.push(Record::new("", "check", status, Subject::new("workspace")));
        return Ok((code, status));
    }
    for key in ["limit", "timeout_seconds", "cases"] {
        context.limit(key, &value[key])?;
    }
    let cargo = &value["cargo"];
    let (baseline, result) = outcome(
        cargo,
        &[
            (0, "passed"),
            (7, "failed"),
            (3, "tool_error"),
            (124, "timeout"),
        ],
    )?;
    let mut row = Record::new("/cargo", "cargo", result, Subject::new("workspace"));
    row.exit_code = Some(baseline);
    if matches!(baseline, 0 | 7) {
        row.metrics(cargo, &["tests", "ignored"])?;
        let failed = list(&cargo["failed_tests"])?.len() as u64;
        check((failed > 0) == (baseline == 7))?;
        row.ratio("failed_tests", failed, integer(&cargo["tests"])?)?;
        if row.counts["ignored"] > 0 {
            row.uncovered.insert("ignored_tests");
        }
        if row.counts["tests"] == 0 {
            row.uncovered.insert("no_tests");
        }
    }
    records.push(row);
    let mut codes = vec![baseline];
    if value["timed_out"].as_bool().ok_or(INVALID)? {
        codes.push(124);
    }
    check(
        value["methods"]
            .as_object()
            .is_some_and(|m| m.len() == METHODS.len()),
    )?;
    for name in METHODS {
        let data = &value["methods"][name];
        let (exit, result) = match (name, data["status"].as_str()) {
            ("mutation", Some("caught")) => outcome(data, &[(0, "caught")])?,
            (_, Some("skipped")) => outcome(data, &[(8, "skipped")])?,
            _ => outcome(data, testing::OUTCOMES)?,
        };
        let root = format!("/methods/{name}");
        let mut subject = Subject::new("workspace");
        subject.mode = Some(name);
        let mut row = Record::new(&root, "check", result, subject);
        row.exit_code = Some(exit);
        summary(&mut row, data, name)?;
        records.push(row);
        codes.push(exit);
        let evidence = list(&data["evidence"])?;
        check(baseline == 0 || evidence.is_empty() && result == "skipped")?;
        check(data["timed_out"] == false || value["timed_out"] == true)?;
        for (i, item) in evidence.iter().enumerate() {
            let path = format!("{root}/evidence/{i}");
            if item.get("version").is_some() || item.get("targets").is_some() || name == "mutation"
            {
                check(item["version"] == value["version"])?;
            }
            match name {
                "mutation" => {
                    campaigns::mutation(item, &path, context, private, records)?;
                }
                "fault" => {
                    check(super::command(item)? == "fault")?;
                    campaigns::fault(item, &path, records)?;
                }
                _ => part(item, &path, name, private, records)?,
            }
            if matches!(exit, 0 | 6) {
                check(item["exit_code"] == exit && item["status"] == result)?;
            }
        }
    }
    check(
        [7, 124, 3, 2, 1, 8, 6, 0]
            .into_iter()
            .find(|c| codes.contains(c))
            == Some(code),
    )?;
    Ok((code, status))
}
