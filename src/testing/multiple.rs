//! Search one synchronous Rust function for distinct counterexamples.
//!
//! [`Tester::sample_many`] uses the ordinary input generator and replay
//! format. Each confirmed failure can be replayed on its own with
//! [`Tester::sample`]. Only run code you trust.
mod events;
mod expressions;
mod objectives;

pub use objectives::{Objectives, Score};

use super::{
    Class, Edition, Failure, Generation, Method, MethodStatus, Status, TestReport, Tester, analyze,
    corpus::examples::{Database, Prime, Summary},
    generic, program,
    run::Executable,
};
use crate::{
    Error,
    incremental::{Entry, Method as Check},
};
use serde_json::Value;
use std::{fmt::Write, fs, ops::Deref, time::Instant};

/// The maximum number of confirmed counterexamples requested in one run.
pub const MAX_FAILURES: usize = 16;

/// Result of [`Tester::sample_many`]. The first confirmed failure is also
/// available through the ordinary [`TestReport`].
#[derive(Debug)]
pub struct MultipleReport {
    /// The single target and the counters for the entire exploration.
    pub report: TestReport,
    /// The requested number of confirmed failures.
    pub limit: usize,
    /// Confirmed counterexamples in order of discovery, including the first.
    pub failures: Vec<Failure>,
    /// Candidates that changed during reduction or in a fresh process.
    pub unstable: Vec<Failure>,
    /// Candidates lacking evidence, for example after a replay timed out.
    pub unconfirmed: Vec<Failure>,
    /// Observed label counts, including inputs that found a failure.
    pub distribution: Option<super::distribution::Report>,
    /// Admitted inputs with at least one undefined label expression.
    pub undefined_labels: u64,
    /// Best observed score and proposal counters when targeting was requested.
    pub score: Option<Score>,
    /// Counts of stored inputs, separate from all measurements of fresh draws.
    pub examples: Summary,
    /// The primary failure came from history and was missed by the new draws.
    pub from_example: bool,
    /// Tokens of reported observations contributed only by the private
    /// examples. Their attempts are outside the fresh sampling budget.
    pub example_replays: Vec<String>,
}

impl Deref for MultipleReport {
    type Target = TestReport;

    fn deref(&self) -> &TestReport {
        &self.report
    }
}

impl MultipleReport {
    /// The usual report with `max_failures` and three lists on its target.
    /// Each element has the same fields as `failure`. Only `failures` contains
    /// confirmed counterexamples. `failure` is null when that list is empty.
    pub fn json(&self) -> Value {
        let mut value = self.report.json();
        value["max_failures"] = self.limit.into();
        if !self.examples.is_empty() {
            value["examples"] = self.examples.json();
        }
        if self.from_example {
            value["failure_from_example"] = true.into();
        }
        if let Some(target) = value["targets"].get_mut(0) {
            target["failures"] = self.failures.iter().map(Failure::json).collect();
            target["unstable"] = self.unstable.iter().map(Failure::json).collect();
            target["unconfirmed"] = self.unconfirmed.iter().map(Failure::json).collect();
            if !self.example_replays.is_empty() {
                target["example_replays"] = serde_json::json!(self.example_replays);
            }
            if let Some(distribution) = &self.distribution {
                target["distribution"] = distribution.json();
                target["distribution"]["undefined"] = self.undefined_labels.into();
            }
            if let Some(score) = &self.score {
                target["search"] = serde_json::json!({
                    "expression": score.expression,
                    "proposals": score.proposals,
                    "scored": score.scored,
                    "undefined": score.undefined,
                    "best": score.best.as_ref().map(|(n, token)| serde_json::json!({
                        "score": n.to_string(), "replay": token,
                    })),
                });
            }
        }
        value
    }

    /// Include one ordinary replay command for each confirmed failure.
    pub fn text(&self, file: &str) -> String {
        let mut out = self.report.render_with_failures(
            file,
            self.edition != Edition::default(),
            None,
            self.failures.get(1..).unwrap_or_default(),
        );
        let _ = writeln!(
            out,
            "max_failures={} confirmed={} unstable={} unconfirmed={}",
            self.limit,
            self.failures.len(),
            self.unstable.len(),
            self.unconfirmed.len()
        );
        if let Some(report) = &self.distribution {
            out.push_str(&report.text());
            if self.undefined_labels > 0 {
                let _ = writeln!(out, "undefined label inputs={}", self.undefined_labels);
            }
        }
        if !self.examples.is_empty() {
            let _ = writeln!(out, "{}", self.examples);
        }
        if self.from_example {
            out.push_str("primary failure reproduced from a saved input\n");
        }
        if let Some(score) = &self.score {
            let _ = write!(
                out,
                "target={:?} proposals={} scored={} undefined={}",
                score.expression, score.proposals, score.scored, score.undefined
            );
            if let Some((best, token)) = &score.best {
                let _ = write!(out, " best={best} replay={token}");
            }
            out.push('\n');
        }
        out
    }

    // Never merge historical inputs into a sample's frequencies or claim
    // that two old recordings still reach distinct sites after an edit.
    fn history(&mut self, mut prime: Prime) {
        let mut may_save = self.report.error.is_none();
        if may_save && let Err(error) = prime.validate() {
            may_save = false;
            if self.failures.is_empty() && prime.failures.is_empty() {
                self.error(error);
            }
        }
        for failure in &self.failures {
            if may_save {
                match prime.save(&failure.replay, &failure.json()) {
                    Ok(saved) => prime.summary.saved += usize::from(saved),
                    Err(_) => prime.summary.not_saved += 1,
                }
            } else {
                prime.summary.not_saved += 1;
            }
        }
        self.examples = prime.summary;
        let (confirmed, mut unstable) = prime
            .failures
            .into_iter()
            .partition::<Vec<_>, _>(|f| f.reproduced);
        if self.failures.is_empty()
            && let Some(failure) = confirmed.into_iter().next()
        {
            self.from_example = true;
            self.report.targets[0].failure = Some(failure.clone());
            self.example_replays.push(failure.replay.clone());
            self.failures.push(failure);
            if self.report.error.is_none() {
                self.report.targets[0].status = Status::Failed;
                self.report.targets[0].methods[0].status = MethodStatus::Failed;
            }
        }
        if !unstable.is_empty() {
            self.example_replays
                .extend(unstable.iter().map(|failure| failure.replay.clone()));
            self.unstable.append(&mut unstable);
            let target = &mut self.report.targets[0];
            if target.status == Status::Tested {
                target.status = Status::Incomplete;
                target.methods[0].status = MethodStatus::Missing;
                target.methods[0].reason = Some("a saved failure did not reproduce".into());
            }
        }
    }

    fn error(&mut self, error: Error) {
        self.report.error = Some(error);
        let target = &mut self.report.targets[0];
        target.status = Status::Incomplete;
        target.methods[0].status = MethodStatus::Missing;
    }

    fn finish(&mut self, cases: usize, outcome: Result<(), Error>) {
        self.report.error = outcome.err();
        generic::finish(&mut self.report);
        let target = &mut self.report.targets[0];
        if target.name.contains("::<") {
            for failure in self
                .failures
                .iter_mut()
                .chain(&mut self.unstable)
                .chain(&mut self.unconfirmed)
            {
                failure.replay = generic::seal(&target.name, &failure.replay);
            }
        }
        target.failure = self.failures.first().cloned();
        let run = &mut target.methods[0];
        if target.generation.is_some() && run.guided == 0 {
            target.generation = Some(Generation::Filter);
        }
        if matches!(self.report.error, Some(Error::Timeout(_))) {
            run.status = MethodStatus::TimedOut;
            target.status = Status::TimedOut;
        } else if self.report.error.is_some() {
            run.status = MethodStatus::Missing;
            target.status = Status::Incomplete;
        } else if target.failure.is_some() {
            run.status = MethodStatus::Failed;
            target.status = Status::Failed;
        } else {
            if !self.unstable.is_empty() {
                run.reason = Some("the failure changed during reduction or replay".into());
            } else if !self.unconfirmed.is_empty() {
                run.reason = Some("no failure could be confirmed".into());
            } else if run.reason.is_none() {
                run.reason = Executable::shortfall(run, cases, 0);
            }
            if run.reason.is_none() {
                run.status = MethodStatus::Passed;
                target.status = Status::Tested;
            }
        }
    }
}

impl Tester {
    /// Search one direct, synchronous function for up to `limit` distinct
    /// failures. The limit must be in `1..=16`. This experiment excludes
    /// proofs, coverage, recorded inputs, async functions and Miri. It always
    /// runs fresh and cannot satisfy a proof obligation.
    ///
    /// One generation stream, seed, case budget and deadline cover the run.
    /// As in [`Self::sample`], small domains can be enumerated and boundary
    /// probes can exceed the requested case count. Shrinking and replays do
    /// not count as generated inputs. Each distinct cause is investigated
    /// once. The search stops at the requested number of confirmations or
    /// when the ordinary exploration ends.
    ///
    /// A cause is a failure kind and, for a panic, the location reported by
    /// Rust, including the column. A helper can therefore group several
    /// callers. Different values in a message do not create separate sites.
    /// When a function catches a panic before another escapes, the ordinary
    /// v1 message can describe the first panic. Site checks use the last
    /// location from the panic hook. A missing location cannot confirm a
    /// panic.
    /// All false results of one postcondition count together. Reductions must
    /// preserve the cause. A fresh process must reproduce the final input,
    /// cause, message and result. A v1 recording stores choices only, so later
    /// source edits may change the outcome. Concrete generic calls retain
    /// their usual type-bound recording.
    ///
    /// Only trusted code should be tested. Failures can repeat side effects.
    /// A timeout or tool error takes precedence over confirmed failures,
    /// which remain available. Unstable or unconfirmed observations alone
    /// leave the test incomplete.
    ///
    /// ```
    /// use verificable::testing::{Kind, Tester};
    ///
    /// let source = r#"
    /// fn select(x: bool) {
    ///     if x { panic!("right") }
    ///     panic!("left")
    /// }
    /// "#;
    /// let mut tester = Tester::default();
    /// let report = tester.sample_many(source, "select", 2)?;
    /// assert_eq!(report.failures.len(), 2);
    /// let second = &report.failures[1];
    /// assert_eq!(second.kind, Kind::FunctionPanicked);
    /// tester.replay = Some(second.replay.clone());
    /// let repeated = tester.sample(source, "select")?;
    /// assert_eq!(repeated.targets[0].failure.as_ref().unwrap().input, second.input);
    /// # Ok::<(), verificable::Error>(())
    /// ```
    pub fn sample_many(
        &self,
        source: &str,
        function: &str,
        limit: usize,
    ) -> Result<MultipleReport, Error> {
        self.sample_with_objectives(source, function, limit, &Objectives::default())
    }

    /// Run [`Self::sample_many`] with label conditions and an optional score.
    /// Only original admitted inputs count towards labels. Passing ones can
    /// steer later draws, after mandatory probes and outside enumeration.
    /// Scores describe observed samples. They do not prove maximality.
    pub fn sample_with_objectives(
        &self,
        source: &str,
        function: &str,
        limit: usize,
        objectives: &Objectives,
    ) -> Result<MultipleReport, Error> {
        self.sample_recorded(source, function, limit, objectives, None)
    }

    /// Like [`Self::sample_with_objectives`], with an optional private
    /// database. Check stored inputs before drawing fresh ones under one
    /// timeout. If the new search misses every failure, a confirmed old
    /// input still fails the run. Do not count it toward a distribution.
    pub fn sample_recorded(
        &self,
        source: &str,
        function: &str,
        limit: usize,
        objectives: &Objectives,
        database: Option<&Database>,
    ) -> Result<MultipleReport, Error> {
        let start = Instant::now();
        objectives.validate()?;
        if !(1..=MAX_FAILURES).contains(&limit) {
            return Err(Error::Input(format!(
                "max failures must be between 1 and {MAX_FAILURES}"
            )));
        }
        if self.prove || self.coverage || self.replay.is_some() {
            return Err(Error::Input(
                "multiple failures require fresh sampling without proof, coverage or replay".into(),
            ));
        }
        let selection = generic::Selection::new(Some(function))?;
        self.validate(selection.name())?;
        let file = analyze::selected(source, &selection)?;
        let (report, selected) = self.prepare(&file, selection.name(), true)?;
        let [root] = selected.as_slice() else {
            return Err(Error::Input(format!("ambiguous function {function}")));
        };
        let mut result = MultipleReport {
            report,
            limit,
            failures: Vec::new(),
            unstable: Vec::new(),
            unconfirmed: Vec::new(),
            distribution: None,
            undefined_labels: 0,
            score: None,
            examples: Summary::default(),
            from_example: false,
            example_replays: Vec::new(),
        };
        let target = &result.targets[0];
        if target.status == Status::Unsupported {
            return Ok(result);
        }
        if target
            .classes
            .iter()
            .any(|c| matches!(c, Class::Async | Class::Unsafe))
            || target.required() != [Method::Pbt]
            || root.plan.as_ref().is_ok_and(|plan| plan.overlap.is_some())
        {
            return Err(Error::Input(
                "multiple failures require a synchronous function without Miri".into(),
            ));
        }
        let plan = program::check(root).map_err(Error::Input)?;
        let observation = objectives.compile(&plan.params, &file.types)?;
        let _entry = Entry::new(Check::Pbt, &target.name, None);
        let mut history = None;
        if let Some(db) = database {
            match db.prime(self, source, function, start) {
                Ok(prime) if prime.report.error.is_some() => {
                    result.report = prime.report;
                    result.examples = prime.summary;
                    result.unconfirmed = prime.failures;
                    return Ok(result);
                }
                Ok(prime) => history = Some(prime),
                Err(error) => {
                    result.error(error);
                    return Ok(result);
                }
            }
        }
        let mut measurements = None;
        let outcome = self.verifier.workspace(start, |runner| {
            fs::create_dir(runner.dir.join("run"))?;
            let hints = program::hints(source, &file, selected.iter().copied(), None);
            let program = program::generate_observed(
                &file,
                &selected,
                program::Flavor::Direct,
                self.edition,
                &hints,
                None,
                observation.as_deref(),
            )?;
            let native = self.direct(runner, &program)?;
            measurements = events::explore(&native, self.cases, &mut result)?;
            Ok(())
        });
        result.finish(self.cases, outcome);
        if let Some(prime) = history {
            result.history(prime);
        }
        if result.report.error.is_none()
            && let Err(error) = objectives.attach(&mut result, measurements)
        {
            result.error(error);
        }
        Ok(result)
    }
}
