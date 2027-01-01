//! Search one synchronous Rust function for distinct counterexamples.
//!
//! [`Tester::sample_many`] uses the ordinary input generator and replay
//! format. Each confirmed failure can be replayed on its own with
//! [`Tester::sample`]. Only run code you trust.
mod events;

use super::{
    Class, Edition, Failure, Generation, Method, MethodStatus, Status, TestReport, Tester, analyze,
    generic, program, run::Executable,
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
        if let Some(target) = value["targets"].get_mut(0) {
            target["failures"] = self.failures.iter().map(Failure::json).collect();
            target["unstable"] = self.unstable.iter().map(Failure::json).collect();
            target["unconfirmed"] = self.unconfirmed.iter().map(Failure::json).collect();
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
        out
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
        let start = Instant::now();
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
        let _entry = Entry::new(Check::Pbt, &target.name, None);
        let outcome = self.verifier.workspace(start, |runner| {
            fs::create_dir(runner.dir.join("run"))?;
            let program = program::generate(
                source,
                &file,
                &selected,
                program::Flavor::Direct,
                self.edition,
            )?;
            let native = self.direct(runner, &program)?;
            events::explore(&native, self.cases, &mut result)
        });
        result.finish(self.cases, outcome);
        Ok(result)
    }
}
