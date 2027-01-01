//! Cargo outcomes determine the mutation score. Standalone evidence stays
//! separate, including any proof that could not be completed.
use super::{
    Failure,
    cargo::{Cause, Outcome},
    discover::Mutation,
    evidence::Evidence,
    options::Options,
    suggest::Suggestion,
};
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

const SCHEMA: &str = "verificable.mutate.v1";
pub(super) const BACKEND: &str = "cargo-mutants 27.1.0";

#[derive(Serialize)]
pub(super) struct Observation {
    pub baseline: Evidence,
    pub changed: Option<Evidence>,
}

#[derive(Serialize)]
pub(super) struct Row {
    id: String,
    package: String,
    file: String,
    function: Option<String>,
    line: usize,
    column: usize,
    name: String,
    genre: String,
    #[serde(flatten)]
    pub cargo: Outcome,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pbt: Option<Observation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub lean: Option<Observation>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<Suggestion>,
    #[serde(skip_serializing_if = "Option::is_none")]
    before: Option<String>,
}

impl Row {
    fn new(m: &Mutation, suggest: bool) -> Self {
        Self {
            id: m.id.clone(),
            package: m.package.clone(),
            file: m.file.clone(),
            function: m.function.clone(),
            line: m.line,
            column: m.column,
            name: m.name.clone(),
            genre: m.genre.clone(),
            cargo: Outcome::new("not_run", "no test run"),
            pbt: None,
            lean: None,
            suggestion: suggest.then(Suggestion::not_run),
            before: None,
        }
    }
}

#[derive(Default, Serialize)]
struct Counts {
    discovered: usize,
    selected: usize,
    skipped: usize,
    outside_selection: usize,
    attempted: usize,
    caught: usize,
    missed: usize,
    unviable: usize,
    timeout: usize,
    unstable: usize,
    error: usize,
    not_run: usize,
    score: Option<f64>,
}

impl Counts {
    fn from_statuses<'a>(
        discovered: usize,
        skipped: usize,
        statuses: impl ExactSizeIterator<Item = &'a str>,
    ) -> Self {
        let mut c = Self {
            discovered,
            selected: statuses.len(),
            skipped,
            outside_selection: discovered.saturating_sub(skipped + statuses.len()),
            ..Self::default()
        };
        for status in statuses {
            match status {
                "caught" => c.caught += 1,
                "missed" => c.missed += 1,
                "timeout" => c.timeout += 1,
                "unstable" => c.unstable += 1,
                "unviable" => c.unviable += 1,
                "not_run" => c.not_run += 1,
                _ => c.error += 1,
            }
        }
        c.attempted = c.selected - c.not_run;
        let viable = c.caught + c.missed;
        if viable > 0 {
            c.score = Some(c.caught as f64 / viable as f64);
        }
        c
    }
}

#[derive(Default, Serialize)]
struct Comparison {
    matched: usize,
    comparable: usize,
    newly_caught: Vec<String>,
    no_longer_caught: Vec<String>,
    before_only: usize,
    current_only: usize,
}

#[derive(Default)]
pub(super) struct Report {
    pub options: Option<Options>,
    pub status: &'static str,
    pub exit_code: u8,
    pub failure: Option<Failure>,
    pub baseline: Option<Outcome>,
    pub mutants: Vec<Row>,
    pub skipped: Vec<Value>,
    pub discovered: usize,
    pub backend: Option<String>,
    comparison: Option<Comparison>,
}

impl Report {
    pub fn select(&mut self, options: &Options, mutants: &[Mutation]) -> Result<(), String> {
        self.mutants = mutants
            .iter()
            .map(|m| Row::new(m, options.suggest))
            .collect();
        if let Some(path) = &options.compare {
            let mut previous = read_previous(path, options)?;
            let mut diff = Comparison::default();
            for row in &mut self.mutants {
                row.before = previous.remove(&row.id);
                if row.before.is_some() {
                    diff.matched += 1;
                } else {
                    diff.current_only += 1;
                }
            }
            diff.before_only = previous.len();
            self.comparison = Some(diff);
        }
        Ok(())
    }

    fn counts(&self) -> Counts {
        Counts::from_statuses(
            self.discovered,
            self.skipped.len(),
            self.mutants.iter().map(|row| row.cargo.status),
        )
    }

    pub fn finish(&mut self) -> (&'static str, u8) {
        if let Some(diff) = &mut self.comparison {
            for row in &self.mutants {
                let Some(before @ ("caught" | "missed")) = row.before.as_deref() else {
                    continue;
                };
                match (before, row.cargo.status) {
                    ("missed", "caught") => diff.newly_caught.push(row.id.clone()),
                    ("caught", "missed") => diff.no_longer_caught.push(row.id.clone()),
                    (_, "caught" | "missed") => {}
                    _ => continue,
                }
                diff.comparable += 1;
            }
        }
        let c = self.counts();
        let mut observations = self
            .mutants
            .iter()
            .flat_map(|row| [&row.pbt, &row.lean])
            .flatten();
        let has = |status| {
            observations.clone().any(|o| {
                o.baseline.status == status
                    || o.changed.as_ref().is_some_and(|e| e.status == status)
            })
        };
        if c.timeout > 0 || has("timeout") {
            ("timeout", 124)
        } else if c.error > 0 || has("error") {
            ("tool_error", 3)
        } else if c.missed > 0 {
            ("missed", 7)
        } else if c.unstable > 0
            || c.unviable > 0
            || c.caught == 0
            || c.not_run > 0
            || self.comparison.as_ref().is_some_and(|d| d.comparable == 0)
            || observations.any(|o| {
                o.baseline.status != "passed"
                    || o.changed
                        .as_ref()
                        .is_none_or(|e| !matches!(e.status, "caught" | "passed"))
            })
        {
            ("incomplete", 8)
        } else {
            ("caught", 0)
        }
    }

    pub fn json(&self) -> Value {
        let options = self.options.as_ref();
        let failure = self.failure.as_ref();
        let error = failure.and_then(|e| e.reason.lines().next());
        let mut result = json!({
            "schema": SCHEMA, "command":"mutate", "version":env!("CARGO_PKG_VERSION"),
            "backend":self.backend,"status":self.status,"exit_code":self.exit_code,"error":error,
            "file_verified":false,"verified":false,
            "scope":options.map(|o| &o.scope),
            "selection":options.map(|o| json!({"file":o.file,"diff":o.diff.is_some(),"limit":o.limit,"id":o.id})),
            "baseline":self.baseline, "summary":self.counts(), "mutants":self.mutants,
            "skipped":self.skipped, "comparison":self.comparison,
        });
        // A caller combining checks can read one cause without guessing
        // which phase failed. Keep every affected row's own cause too.
        let trials = self
            .baseline
            .iter()
            .chain(self.mutants.iter().map(|row| &row.cargo));
        let cause = failure
            .and_then(|e| e.build.as_ref())
            .into_iter()
            .chain(trials.filter_map(|outcome| outcome.build.as_ref()))
            .map(|failure| failure.cause)
            .min_by_key(|cause| match cause {
                Cause::DiskFull => 0,
                Cause::Unknown => 2,
                _ => 1,
            });
        if let Some(cause) = cause {
            result["cause"] = json!(cause);
        }
        verificable::incremental::annotate(&mut result);
        result
    }

    pub fn print(&self) {
        let status = self.status;
        let counts = self.counts();
        if let Some(failure) = &self.failure
            && let Some(build) = &failure.build
        {
            println!("{}", failure.reason);
            build.print_stderr();
        }
        if let Some(baseline) = &self.baseline {
            println!(
                "Original project {} ({} tests). {}",
                baseline.status, baseline.tests, baseline.reason
            );
            if let Some(build) = &baseline.build {
                build.print_stderr();
            }
            for name in &baseline.failed_tests {
                println!("  failed {name}");
            }
        }
        for row in &self.mutants {
            println!("{} {} {}", row.cargo.status, row.id, row.name);
            if status != "listed" {
                println!("  {}", row.cargo.reason);
                if let Some(build) = &row.cargo.build {
                    build.print_stderr();
                }
                for test in &row.cargo.failed_tests {
                    println!("  failed {test}");
                }
            }
            for (label, result) in [("pbt", &row.pbt), ("lean", &row.lean)] {
                if let Some(o) = result {
                    let e = o.changed.as_ref().unwrap_or(&o.baseline);
                    println!(
                        "  {label} baseline={} changed={} {}",
                        o.baseline.status,
                        o.changed.as_ref().map_or("not_run", |e| e.status),
                        e.reason
                    );
                }
            }
            if let Some(suggestion) = &row.suggestion {
                suggestion.print();
            }
        }
        if !self.skipped.is_empty() {
            println!(
                "Excluded {} candidates. See --json for the reasons.",
                self.skipped.len()
            );
        }
        if let Some(c) = &self.comparison {
            println!(
                "Compared {} runnable pairs. Newly caught={} no longer caught={} unmatched={}",
                c.comparable,
                c.newly_caught.len(),
                c.no_longer_caught.len(),
                c.current_only + c.before_only
            );
        }
        println!(
            "Cargo mutation test {status}. discovered={} selected={} attempted={} caught={} missed={} unviable={} timeout={} unstable={} error={} not_run={}",
            counts.discovered,
            counts.selected,
            counts.attempted,
            counts.caught,
            counts.missed,
            counts.unviable,
            counts.timeout,
            counts.unstable,
            counts.error,
            counts.not_run
        );
        if let Some(score) = counts.score {
            println!(
                "Caught {:.1}% of the repeatable, runnable mutations. This is not a proof.",
                score * 100.0
            );
        }
    }
}

// Compare only the same implementation edits and the same Cargo test scope.
// Changes to the set of test functions within that scope are intentional.
fn read_previous(path: &Path, opts: &Options) -> Result<BTreeMap<String, String>, String> {
    use std::io::Read;
    const MAX: u64 = 64 * 1024 * 1024;
    let file =
        std::fs::File::open(path).map_err(|e| format!("cannot open --compare report: {e}"))?;
    let mut bytes = Vec::new();
    if !file.metadata().is_ok_and(|m| m.is_file() && m.len() <= MAX)
        || file.take(MAX + 1).read_to_end(&mut bytes).is_err()
        || bytes.len() as u64 > MAX
    {
        return Err("--compare requires a report file of at most 64 MiB".into());
    }
    let data: Value = serde_json::from_slice(&bytes).map_err(|_| "invalid --compare JSON")?;
    if data["schema"] != SCHEMA
        || data["command"] != "mutate"
        || data["backend"] != BACKEND
        || data["scope"] != json!(opts.scope)
        || data["baseline"]["status"] != "passed"
        || data["baseline"]["tests"].as_u64().is_none_or(|n| n == 0)
        || data["baseline"]["failed_tests"] != json!([])
    {
        return Err("--compare needs a prior mutate --json run with the same backend and Cargo scope and a passing original".into());
    }
    let mut old = BTreeMap::new();
    for row in data["mutants"]
        .as_array()
        .ok_or("missing mutation list in --compare report")?
    {
        let id = row["id"]
            .as_str()
            .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or("missing mutation ID")?;
        let status = row["status"].as_str().ok_or("missing mutation outcome")?;
        if matches!(status, "caught" | "missed") {
            let failures = row["failed_tests"]
                .as_array()
                .ok_or("missing failed_tests in --compare")?;
            if (status == "caught") == failures.is_empty()
                || failures
                    .iter()
                    .any(|f| f.as_str().is_none_or(str::is_empty))
                || row["tests"] != data["baseline"]["tests"]
                || failures.len() as u64 > row["tests"].as_u64().unwrap_or_default()
            {
                return Err("inconsistent mutation outcome in --compare report".into());
            }
        }
        if !matches!(
            status,
            "caught" | "missed" | "timeout" | "unstable" | "error" | "unviable" | "not_run"
        ) || old.insert(id.to_owned(), status.to_owned()).is_some()
        {
            return Err("invalid outcome or duplicate ID in --compare report".into());
        }
    }
    let discovered = data["summary"]["discovered"]
        .as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .ok_or("missing --compare discovery count")?;
    let skipped = data["skipped"]
        .as_array()
        .ok_or("missing --compare exclusions")?
        .len();
    let counts = Counts::from_statuses(discovered, skipped, old.values().map(String::as_str));
    let consistent = match (data["status"].as_str(), data["exit_code"].as_u64()) {
        (Some("caught"), Some(0)) => counts.selected > 0 && counts.caught == counts.selected,
        (Some("missed"), Some(7)) => counts.missed > 0 && counts.error + counts.timeout == 0,
        (Some("incomplete"), Some(8)) => counts.missed + counts.timeout + counts.error == 0,
        (Some("timeout"), Some(124)) | (Some("tool_error"), Some(3)) => true,
        _ => false,
    };
    if !consistent || counts.selected + skipped > discovered || data["summary"] != json!(counts) {
        return Err("inconsistent --compare summary or exit code".into());
    }
    Ok(old)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, status: &'static str) -> Row {
        Row {
            id: id.into(),
            package: "store".into(),
            file: "src/lib.rs".into(),
            function: Some("settle".into()),
            line: 2,
            column: 9,
            name: "change the condition".into(),
            genre: "BinaryOperator".into(),
            cargo: Outcome::new(status, ""),
            pbt: None,
            lean: None,
            suggestion: None,
            before: None,
        }
    }

    #[test]
    fn a_disk_error_takes_priority_without_overwriting_another_diagnosis() {
        use crate::mutate::cargo::{BuildFailure, Trial};

        let mut report = Report {
            discovered: 2,
            mutants: vec![row("a", "error"), row("b", "error")],
            ..Report::default()
        };
        for (row, stderr) in report
            .mutants
            .iter_mut()
            .zip(["PRIVATE", "No space left on device"])
        {
            let failure = Trial::BuildFailed(BuildFailure::from_stderr(stderr.as_bytes()));
            row.cargo = failure.classify(None, None);
        }
        (report.status, report.exit_code) = report.finish();
        let value = report.json();
        assert_eq!(value["cause"], "disk_full");
        assert_eq!(value["mutants"][0]["cause"], "unknown");
        assert_eq!(value["mutants"][1]["cause"], "disk_full");
        assert_eq!(value["summary"]["error"], 2);
        assert!(!value.to_string().contains("PRIVATE"));
    }

    #[test]
    fn an_observer_must_pass_on_the_original_before_it_can_catch_a_change() {
        for baseline in ["caught", "failed", "passed", "unsupported"] {
            let mut original = row("a", "caught");
            original.pbt = Some(Observation {
                baseline: Evidence::new(baseline, ""),
                changed: None,
            });
            let mut report = Report {
                discovered: 1,
                mutants: vec![original],
                ..Report::default()
            };
            assert_eq!(report.finish(), ("incomplete", 8), "{baseline}");
        }
    }

    #[test]
    fn a_perfect_score_can_still_be_incomplete() {
        for (status, expected) in [
            ("caught", 0),
            ("missed", 7),
            ("unviable", 8),
            ("unstable", 8),
            ("not_run", 8),
            ("timeout", 124),
            ("error", 3),
        ] {
            let mut report = Report {
                discovered: 2,
                mutants: vec![row("a", "caught"), row("b", status)],
                ..Report::default()
            };
            assert_eq!(report.finish().1, expected, "{status}");
            let score = if status == "missed" { 0.5 } else { 1.0 };
            assert_eq!(report.counts().score, Some(score), "{status}");
        }
    }
}
