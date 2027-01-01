//! Read only the fields that can contribute to a timeline. Neither of the
//! two copies of the input or replay token is needed, even for a retry.
use super::{
    fault,
    render::{View, label},
    trace,
};
use serde::{Deserialize, de::IgnoredAny};
use verificable::testing::TestReport;

const INVALID: &str = "invalid or inconsistent timeline evidence";
const EXPECTED: &str = "expected a test --json project report or an Injector::trace() JSON array";

#[derive(Deserialize)]
struct Project {
    scope: String,
    status: String,
    exit_code: u8,
    verified: bool,
    error: Option<IgnoredAny>,
    files: Vec<Source>,
}

#[derive(Deserialize)]
struct Source {
    targets: Vec<Target>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    line: Option<usize>,
    property: String,
    status: String,
    failure: Option<IgnoredAny>,
    dst: Option<Receipt>,
}

#[derive(Deserialize)]
struct Receipt {
    protocol: u8,
    package: String,
    name: String,
    engine: String,
    status: String,
    inputs: u64,
    paths: u64,
    samples: u64,
    steps: u64,
    failures: u64,
    interrupted: bool,
    interruption: Option<String>,
    exhausted: bool,
    schedule_controlled: Option<bool>,
    replay_mode: Option<String>,
    replay_outcome: Option<String>,
    error: Option<IgnoredAny>,
    failure: Option<Failure>,
}

#[derive(Deserialize)]
struct Failure {
    trace: Option<String>,
    states: Option<String>,
    reason: Option<String>,
    schedule_seed: Option<u64>,
    path_seed: Option<u64>,
    reproduced: bool,
    replay_available: Option<bool>,
    input_encoding: Option<String>,
    #[serde(default)]
    details_truncated: bool,
    #[serde(default)]
    input_truncated: bool,
    #[serde(default)]
    choices_truncated: bool,
}

pub(super) fn load(bytes: &[u8], selector: Option<&str>) -> Result<Vec<View>, &'static str> {
    let text = std::str::from_utf8(bytes).map_err(|_| EXPECTED)?;
    if text.trim_ascii_start().starts_with('[') {
        if selector.is_some() {
            return Err("--scenario needs a project report");
        }
        let events = serde_json::from_str(text).map_err(|_| EXPECTED)?;
        return Ok(vec![fault::calls(events)?]);
    }

    let report: Project = serde_json::from_str(text).map_err(|_| EXPECTED)?;
    if report.scope != "project"
        || report.verified
        || report.exit_code == 6 && report.error.is_some()
        || !matches!(report.exit_code, 1 | 2 | 3 | 6 | 7 | 8 | 124)
        || report.status != TestReport::status_for_code(report.exit_code)
    {
        return Err(INVALID);
    }

    let mut views = Vec::new();
    for target in report.files.iter().flat_map(|file| &file.targets) {
        if target.dst.is_none()
            && !matches!(
                target.property.as_str(),
                "sim" | "threads" | "model" | "tokio" | "turmoil"
            )
        {
            continue;
        }
        let name = &target.name;
        let package = target.dst.as_ref().map(|r| r.package.as_str());
        if report.exit_code == 6 && (target.status != "tested" || target.dst.is_none())
            || name.is_empty()
            || package.is_some_and(str::is_empty)
        {
            return Err(INVALID);
        }
        if let Some(s) = selector {
            if s != name && !package.is_some_and(|p| s == format!("{p}::{name}")) {
                continue;
            }
            if !views.is_empty() {
                return Err("ambiguous scenario. Use --scenario PACKAGE::NAME");
            }
        }
        let title =
            package.map_or_else(|| label(name), |p| format!("{}::{}", label(p), label(name)));
        let mut view = View::new(title);
        let line = target
            .line
            .filter(|&n| n > 0)
            .map(|n| format!(", registration line {n}"))
            .unwrap_or_default();
        view.add(
            None,
            "Project",
            format!("{} (exit {}){line}", report.status, report.exit_code),
        );
        if let Some(dst) = &target.dst {
            dst.describe(target, &mut view)?;
        } else {
            view.gap("No scenario receipt. Outcome, schedule and failure location unavailable.");
        }
        views.push(view);
    }
    if views.is_empty() {
        return Err("no matching registered scenario. Check the report and --scenario");
    }
    Ok(views)
}

impl Receipt {
    fn describe(&self, target: &Target, view: &mut View) -> Result<(), &'static str> {
        let real = matches!(self.engine.as_str(), "tokio" | "turmoil");
        let mode = if real {
            "input_only"
        } else {
            "controlled_path"
        };
        // The original model and thread receipts predate the mode fields.
        let explicit = real || self.engine == "sim";
        if self.protocol != 1
            || self.name != target.name
            || self.engine != target.property
            || !matches!(
                self.engine.as_str(),
                "model" | "threads" | "sim" | "tokio" | "turmoil"
            )
            || (explicit || self.replay_mode.is_some()) && self.replay_mode.as_deref() != Some(mode)
            || (explicit || self.schedule_controlled.is_some())
                && self.schedule_controlled != Some(!real)
            || real && (self.steps != 0 || self.paths != 0 || self.failures > 1)
            || !real && (self.inputs > self.paths || self.failures > self.paths)
            || self.samples > self.paths
            || self.failures > 0 && self.inputs == 0
            || self.failures == 0 && (self.failure.is_some() || target.failure.is_some())
            || self.status != "error" && self.error.is_some()
            || self.interrupted != self.interruption.is_some()
        {
            return Err(INVALID);
        }
        let status = self.status.as_str();
        let result = match status {
            "passed" | "sampled"
                if self.inputs > 0
                    && !self.interrupted
                    && !self.exhausted
                    && (real || self.steps > 0)
                    && (status != "passed" || !real && self.samples == 0) =>
            {
                "tested"
            }
            "failed" if self.failures > 0 => "failed",
            "not_reproduced" if real && self.replay_outcome.as_deref() == Some("passed") => {
                "incomplete"
            }
            "empty" | "error" => "incomplete",
            "exhausted" if self.exhausted => "incomplete",
            "interrupted" if self.interrupted => "incomplete",
            _ => return Err(INVALID),
        };
        if target.status != result || self.failures > 0 && !matches!(status, "failed" | "error") {
            return Err(INVALID);
        }
        let engine = match self.engine.as_str() {
            "tokio" => "real Tokio",
            "turmoil" => "Turmoil hosts",
            other => other,
        };
        view.add(None, "Scenario", format!("{engine} ({mode})"));
        if result == status {
            view.add(None, "Result", result);
        } else {
            view.add(None, "Result", format!("{result} ({status})"));
        }
        view.add(
            None,
            "Totals",
            format!(
                "inputs={}  paths={}  samples={}  steps={}  failures={}",
                self.inputs, self.paths, self.samples, self.steps, self.failures
            ),
        );
        self.replay(view, real, explicit)?;
        if let Some(why) = &self.interruption {
            let reason = match why.as_str() {
                "Budget" | "StepLimit" | "PathLimit" | "Blocked" | "External" => why,
                _ => "unavailable",
            };
            view.add(None, "INCOMPLETE", format!("Search interrupted ({reason})"));
        }
        if self.exhausted {
            view.add(None, "INCOMPLETE", "Input generation exhausted");
        }
        if real {
            view.gap(if self.engine == "turmoil" {
                "Turmoil simulates host I/O. No task schedule or packet trace was recorded."
            } else {
                "No schedule, actors, choices or observations recorded on real Tokio."
            });
        }
        if let Some(failure) = &self.failure {
            failure.describe(view, &self.engine, (self.paths, self.steps))?;
        } else if self.failures > 0 {
            view.gap("Failure details and location missing.");
        } else if !real {
            view.gap(
                "Only totals recorded. Individual choices, faults and observations unavailable.",
            );
        }
        Ok(())
    }

    fn replay(&self, view: &mut View, real: bool, explicit: bool) -> Result<(), &'static str> {
        let reproduced = self.failure.as_ref().is_some_and(|f| f.reproduced);
        let outcome = match self.replay_outcome.as_deref() {
            Some("passed") if real && self.status == "not_reproduced" => {
                "passed on input retry. Original failure not reproduced"
            }
            Some("different_failure") if real && self.status == "failed" && !reproduced => {
                "different_failure on input retry"
            }
            Some("same_failure") if real && self.status == "failed" && reproduced => {
                "same_failure on input retry"
            }
            Some("same_failure") if !real && self.status == "failed" && reproduced => {
                "same_failure on controlled replay"
            }
            None if !explicit && reproduced => "reproduced on controlled replay",
            None if !reproduced => return Ok(()),
            _ => return Err(INVALID),
        };
        if self.inputs != 1 || self.paths != u64::from(!real) || self.interrupted || self.exhausted
        {
            return Err(INVALID);
        }
        view.add(None, if real { "Input retry" } else { "Replay" }, outcome);
        Ok(())
    }
}

impl Failure {
    fn describe(
        &self,
        view: &mut View,
        engine: &str,
        totals: (u64, u64),
    ) -> Result<(), &'static str> {
        for (flag, message) in [
            (
                self.input_truncated || self.input_encoding.as_deref() == Some("json-prefix"),
                "Input truncated in the report.",
            ),
            (
                self.choices_truncated,
                "Encoded choices truncated in the report.",
            ),
            (
                self.details_truncated,
                "Failure details truncated in the report.",
            ),
            (
                self.replay_available == Some(false),
                "Replay token unavailable.",
            ),
        ] {
            if flag {
                view.gap(message);
            }
        }
        // Protocol 1 restricts each display field to 16 KiB. Keep the
        // parser's allocation bounded even if a preview is malformed.
        if [&self.trace, &self.states, &self.reason]
            .into_iter()
            .flatten()
            .any(|s| s.len() > 16 * 1024)
        {
            return Err("timeline preview exceeds 16 KiB");
        }
        if matches!(engine, "tokio" | "turmoil") {
            if self.trace.is_some()
                || self.states.is_some()
                || self.schedule_seed.is_some()
                || self.path_seed.is_some()
            {
                return Err(INVALID);
            }
            let kind = if self
                .reason
                .as_deref()
                .is_some_and(|s| s.starts_with("panic: "))
            {
                "panicked"
            } else {
                "failed"
            };
            view.add(
                None,
                "FAILURE",
                format!(
                    "{} {kind}. Failure step unavailable.",
                    if engine == "turmoil" {
                        "Turmoil simulation"
                    } else {
                        "Tokio property"
                    }
                ),
            );
        } else {
            trace::describe(
                view,
                engine,
                self.trace.as_deref(),
                self.states.as_deref(),
                self.reason.as_deref(),
                self.details_truncated,
                totals,
            );
        }
        Ok(())
    }
}
