//! Differential tests of two trusted, standalone Rust files.
//!
//! [Tester::compare_behavior] compiles the two selections into separate
//! modules. It samples the intersection of their entry preconditions and
//! compares normal returns, unwinding panics and the final values of mutable
//! arguments. It does not check postconditions or establish a theorem.
//! Ordinary file tests and proofs remain separate obligations.
mod build;
mod events;
mod select;

use super::{Edition, Tester, analyze, generic, harness::choices, report::replay_path};
use crate::{
    Error,
    incremental::{Entry, Method},
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{collections::BTreeMap, fmt, fs, ops::Range, time::Instant};

/// Evidence for a single matched target or an explanation of its exclusion.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Status {
    /// Enough different inputs ran and none revealed a difference.
    Tested,
    /// A fresh process confirmed the difference, including both observations.
    Changed,
    /// At least one version disagreed with itself.
    Unstable,
    /// A declaration was absent, incompatible or unsupported.
    Skipped,
    /// The common domain was empty, the budget was insufficient or only a
    /// passing replay ran.
    Incomplete,
    /// A test or build timed out.
    Timeout,
    /// Compilation, execution or evidence collection failed.
    ToolError,
}

impl Status {
    /// Stable machine-readable name.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Tested => "tested",
            Self::Changed => "changed",
            Self::Unstable => "unstable",
            Self::Skipped => "skipped",
            Self::Incomplete => "incomplete",
            Self::Timeout => "timeout",
            Self::ToolError => "tool_error",
        }
    }
}

/// An observation of one call. Panic payloads are deliberately excluded.
#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Observation {
    /// Complete structural value on a normal return, including unit.
    pub result: Option<String>,
    /// Whether the body unwound.
    pub panicked: bool,
    /// Each mutable argument after the call, even after unwinding.
    pub after: BTreeMap<String, String>,
}

impl fmt::Display for Observation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.result.as_deref().unwrap_or("panic"))?;
        for (name, value) in &self.after {
            write!(f, " {name}={value}")?;
        }
        Ok(())
    }
}

/// One input where execution stopped. A guard failure has no body observations.
#[derive(Debug, Serialize)]
pub struct Witness {
    /// How this input stopped the search.
    pub kind: String,
    /// Initial arguments, in the same format as ordinary PBT.
    pub input: BTreeMap<String, String>,
    /// The baseline observation.
    pub old: Option<Observation>,
    /// The proposed observation.
    pub new: Option<Observation>,
    /// Second baseline observation when a version disagreed with itself.
    pub old_repeat: Option<Observation>,
    /// Second proposed observation when a version disagreed with itself.
    pub new_repeat: Option<Observation>,
    /// Which side was unstable or had a panicking guard.
    pub side: Option<String>,
    /// Changed aspects of a confirmed observation.
    pub differences: Vec<&'static str>,
    /// Ordinary file PBT choices, bound to the concrete call for a generic.
    pub replay: String,
    /// Whether simplification completed.
    pub shrunk: bool,
    /// Whether a fresh process reproduced the observations.
    pub reproduced: bool,
}

/// One selected name, matched independently of declaration order.
#[derive(Debug, Serialize)]
pub struct Target {
    /// Qualified name or concrete instantiation.
    pub name: String,
    /// Original declaration ranges for separate source comparison.
    #[serde(skip)]
    pub baseline: Option<Range<usize>>,
    /// Current declaration range, if present.
    #[serde(skip)]
    pub current: Option<Range<usize>>,
    /// Whether the baseline supplied an executable entry precondition.
    pub baseline_requires: Option<bool>,
    /// Whether the proposed function supplied an executable precondition.
    pub current_requires: Option<bool>,
    /// How the comparison ended.
    pub status: Status,
    /// Why this target did not complete.
    pub reason: Option<String>,
    /// Distinct inputs on which both versions ran.
    pub inputs: u64,
    /// Distinct candidates rejected by at least one precondition.
    pub filtered: u64,
    /// Generator draws before deduplication.
    pub attempts: u64,
    /// Draws that repeated a previous input.
    pub duplicates: u64,
    /// Proposals based on precondition constraints.
    pub guided: u64,
    /// True only for complete enumeration of the original argument domain.
    pub exhaustive: bool,
    /// Maximum generated collection length when applicable.
    pub max_length: Option<usize>,
    /// First counterexample or unstable input after simplification.
    pub witness: Option<Witness>,
    #[serde(skip)]
    arguments: Vec<String>,
}

impl Target {
    fn stop(&mut self, status: Status, reason: impl Into<String>) {
        self.status = status;
        self.reason = Some(reason.into());
    }
}

/// A fresh differential experiment. Inspect the individual rows even on a
/// review or tool failure. Source declaration changes are reported separately.
#[derive(Debug)]
#[must_use]
pub struct Report {
    /// Edition of both subject modules.
    pub edition: Edition,
    /// Input generator seed.
    pub seed: u64,
    /// Minimum distinct common inputs per target unless enumerated.
    pub cases: usize,
    /// True if only a recorded input was requested.
    pub replay: bool,
    /// Includes skipped functions and any that could not finish.
    pub targets: Vec<Target>,
    /// A tool, evidence or timeout failure that interrupted the experiment.
    pub error: Option<Error>,
}

impl Report {
    /// A changed target remains visible even when a later tool fails.
    pub fn changed(&self) -> bool {
        self.targets.iter().any(|t| t.status == Status::Changed)
    }

    /// Aggregate status for the behavioral experiment alone.
    pub fn status(&self) -> Status {
        match &self.error {
            Some(Error::Timeout(_)) => Status::Timeout,
            Some(_) => Status::ToolError,
            None if self.changed() => Status::Changed,
            None if self.targets.iter().any(|t| t.status == Status::Unstable) => Status::Unstable,
            None if !self.targets.is_empty()
                && self.targets.iter().all(|t| t.status == Status::Tested) =>
            {
                Status::Tested
            }
            None => Status::Incomplete,
        }
    }

    /// Machine-readable evidence. The CLI adds a redacted error if needed.
    pub fn json(&self) -> Value {
        json!({
            "status": self.status(), "edition": self.edition.as_str(), "seed": self.seed,
            "cases": self.cases, "replay": self.replay,
            "inputs": self.targets.iter().map(|t| t.inputs).sum::<u64>(),
            "filtered": self.targets.iter().map(|t| t.filtered).sum::<u64>(),
            "targets": self.targets, "error": null,
        })
    }

    /// Human-readable observations and commands for replaying just the input.
    pub fn text(&self, baseline: &str, current: &str) -> String {
        use fmt::Write;
        let mut out = format!(
            "behavior={} seed={} edition={}\n",
            self.status().as_str(),
            self.seed,
            self.edition
        );
        for t in &self.targets {
            let _ = write!(out, "{} {}", t.status.as_str(), t.name);
            if let Some(w) = &t.witness {
                let args: Vec<_> = t
                    .arguments
                    .iter()
                    .filter_map(|k| w.input.get(k).map(String::as_str))
                    .collect();
                let _ = write!(out, "({})", args.join(", "));
                if let (Some(a), Some(b)) = (&w.old, &w.new) {
                    let _ = write!(out, ": old {a}, new {b}");
                }
                if let (Some(a), Some(b)) = (&w.old_repeat, &w.new_repeat) {
                    let _ = write!(out, " (repeat old {a}, new {b})");
                }
                if let Some(side) = &w.side {
                    let _ = write!(out, " side={side}");
                }
                let _ = write!(out, " shrunk={} reproduced={}", w.shrunk, w.reproduced);
            }
            let _ = write!(out, " inputs={} filtered={}", t.inputs, t.filtered);
            if let Some(reason) = &t.reason {
                let _ = write!(out, " {reason}");
            }
            out.push('\n');
            if let Some(w) = &t.witness {
                let _ = writeln!(
                    out,
                    "  replay: cargo verificable compare --baseline {} --behavior --function {} --edition {} --seed {} --replay {} -- {}",
                    replay_path(baseline),
                    replay_path(&t.name),
                    self.edition,
                    self.seed,
                    w.replay,
                    replay_path(current)
                );
            }
        }
        out
    }
}

impl Tester {
    /// Compare two trusted source files using fresh, shared property-test
    /// inputs. Select one name for replay, including its type arguments.
    /// This never reads a previous test success or discharges a proof.
    pub fn compare_behavior(
        &self,
        baseline: &str,
        current: &str,
        function: Option<&str>,
    ) -> Result<Report, Error> {
        let start = Instant::now();
        if self.prove {
            return Err(Error::Input(
                "run proofs separately from behavior comparison".into(),
            ));
        }
        let selection = generic::Selection::new(function)?;
        let mut tester = self.clone();
        if let (generic::Selection::Concrete(call), Some(token)) = (&selection, &self.replay) {
            tester.replay = Some(generic::choices(&call.name, token)?.to_owned());
        }
        tester.validate(selection.name())?;
        let old = analyze::behavior(baseline, &selection)?;
        let new = analyze::behavior(current, &selection)?;
        let mut report = Report {
            edition: self.edition,
            seed: self.seed,
            cases: self.cases,
            replay: self.replay.is_some(),
            targets: Vec::new(),
            error: None,
        };
        let work = select::pairs(&old, &new, selection.name(), &mut report)?;
        if work.rows.is_empty() {
            return Ok(report);
        }
        let run = self.verifier.workspace(start, |runner| {
            fs::create_dir(runner.dir.join("run"))?;
            let program = build::generate(
                (baseline, &old, &work.old),
                (current, &new, &work.new),
                self.edition,
            )?;
            let native = tester.direct(runner, &program)?;
            for (index, &row) in work.rows.iter().enumerate() {
                let target = &mut report.targets[row];
                // An ordinary cached PBT pass has no paired observations.
                let _entry = Entry::new(Method::Pbt, &target.name, None);
                target.reason = None;
                if let Err(error) = events::check(&tester, &native, index, target) {
                    let status = if matches!(error, Error::Timeout(_)) {
                        Status::Timeout
                    } else {
                        Status::ToolError
                    };
                    target.stop(status, "behavior execution did not finish");
                    return Err(error);
                }
            }
            Ok(())
        });
        report.error = run.err();
        Ok(report)
    }
}
