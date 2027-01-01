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
    corpus::examples::{Confirmation, Database, History, Snapshot, Summary, Witness},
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
    /// Confirmed counterexamples, fresh ones first, then distinct saved causes.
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

    fn record(&mut self, witness: Witness) {
        match witness.confirmation {
            Confirmation::Confirmed => self.failures.push(witness.failure),
            Confirmation::Changed => self.unstable.push(witness.failure),
            Confirmation::Missing => self.unconfirmed.push(witness.failure),
        }
    }

    // Prefer the generator's reduced witness. An edit can make several
    // different tapes reach one site. A replay must never appear twice,
    // even when a fresh run on that tape reached a different site.
    fn merge_history(&mut self, history: History, mut seen: events::Sites) -> usize {
        let fresh = self.failures.len();
        for item in history.failures {
            let failure = &item.failure;
            let cause = item.cause();
            // An unstable input says nothing about a different, repeatable
            // witness at the same location.
            if (failure.reproduced && self.failures.len() == self.limit)
                || self
                    .failures
                    .iter()
                    .chain(&self.unstable)
                    .chain(&self.unconfirmed)
                    .any(|other| other.replay == failure.replay)
                || seen.get(&cause).is_some_and(|previous| {
                    *previous == Confirmation::Confirmed || !failure.reproduced
                })
            {
                continue;
            }
            seen.insert(cause, item.confirmation);
            self.example_replays.push(failure.replay.clone());
            self.record(item);
        }
        self.from_example = fresh == 0 && !self.failures.is_empty();
        fresh
    }

    fn save(&mut self, snapshot: &Snapshot, fresh: usize) {
        if self.report.error.is_none()
            && let Err(error) = snapshot.validate()
        {
            self.error(error);
        }
        if self.report.error.is_some() {
            self.examples.not_saved += fresh;
            return;
        }
        for failure in &self.failures[..fresh] {
            match snapshot.save(&self.report, &failure.replay, &failure.json()) {
                Ok(saved) => self.examples.saved += usize::from(saved),
                Err(_) => self.examples.not_saved += 1,
            }
        }
        if let Err(error) = snapshot.remaining() {
            self.error(error);
        }
    }

    fn error(&mut self, error: Error) {
        let target = &mut self.report.targets[0];
        if matches!(error, Error::Timeout(_)) {
            target.status = Status::TimedOut;
            target.methods[0].status = MethodStatus::TimedOut;
        } else {
            target.status = Status::Incomplete;
            target.methods[0].status = MethodStatus::Missing;
        }
        self.report.error = Some(error);
    }

    fn finish(&mut self, cases: usize, outcome: Result<(), Error>) {
        if let Err(error) = outcome {
            self.error(error);
        }
        generic::finish(&mut self.report);
        let target = &mut self.report.targets[0];
        if target.name.contains("::<") {
            for replay in &mut self.example_replays {
                *replay = generic::seal(&target.name, replay);
            }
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
        if self.report.error.is_some() {
            return;
        }
        if target.failure.is_some() {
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
    /// timeout. Fresh witnesses come first, followed by confirmed causes
    /// missed by the new draws, up to the same limit. Only the fresh draws
    /// contribute to method counts, labels and scores.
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
        let snapshot = match database
            .map(|db| db.prepare_search(self, source, &result.report, &selected, start))
            .transpose()
        {
            Ok(snapshot) => snapshot,
            Err(error) => {
                result.error(error);
                return Ok(result);
            }
        };
        let mut history = History::default();
        let mut seen = events::Sites::new();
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
            if let Some(snapshot) = &snapshot {
                history.replay_saved(snapshot, &native, &mut result.examples, limit)?;
            }
            measurements = events::explore(&native, self.cases, &mut result, &history, &mut seen)?;
            Ok(())
        });
        let fresh = result.merge_history(history, seen);
        result.finish(self.cases, outcome);
        if result.report.error.is_none()
            && let Err(error) = objectives.attach(&mut result, measurements)
        {
            result.error(error);
        }
        if let Some(snapshot) = &snapshot {
            result.save(snapshot, fresh);
        }
        Ok(result)
    }
}
