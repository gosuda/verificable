//! Run contracts as property-based tests on functions outside the proof
//! language. A [`Status::Tested`] function passed on the inputs that were
//! tried. By default, functions that Lean can prove are reported as
//! [`Status::ProofRequired`]. [`Tester::sample`] explicitly requests a
//! separate experiment on one function. It can never establish a proof.
//!
//! A Rust `#[hax_lib::requires(...)]` can guide input generation. Integer
//! comparisons, guarded sums and differences, and indices bounded by a
//! slice or vector length can be drawn together. An unknown call or possible
//! panic stops the analysis. The original predicate still runs on each
//! candidate. Independent boundary probes can expose a panic in the
//! predicate itself, such as unsigned subtraction without a prior guard.
//! Only a full enumeration of the original argument types can give
//! [`MethodRun::exhaustive`], even when only one value satisfies a bound.
//!
//! ```
//! use verificable::testing::{Generation, Tester};
//!
//! let source = r"
//! #[hax_lib::requires(!items.is_empty() && i < items.len())]
//! pub fn element(i: usize, items: &[u8]) -> u8 { items[i] }
//! ";
//! let plan = Tester::default().plan(source, None)?;
//! assert_eq!(plan.targets[0].generation, Some(Generation::Direct));
//! # Ok::<(), verificable::Error>(())
//! ```
//!
//! Unlike a proof, a test executes the code. Only test sources you trust.
mod analyze;
mod asynchronous;
pub mod behavior;
mod calls;
pub mod cases;
mod contract;
pub mod corpus;
mod coverage;
pub mod distribution;
pub mod dst;
mod edition;
mod execute;
pub mod fault;
mod generation;
mod generic;
pub mod history;
mod incremental;
mod listing;
mod mentions;
pub mod multiple;
mod names;
pub mod network;
mod objects;
mod program;
mod project;
mod prove;
mod report;
mod run;
pub mod scenario;
pub mod schedule;
pub mod search;
#[cfg(feature = "tokio")]
pub mod sim;
pub mod stateful;
pub mod storage;
pub mod threads;
#[cfg(feature = "tokio")]
pub mod transaction;
#[cfg(feature = "tokio")]
pub mod turmoil;
mod types;

#[cfg(test)]
mod tests;

/// Compiled into the generated programs. The parent uses the same encoding.
mod harness {
    #[allow(dead_code)]
    pub mod choices;
    #[cfg(test)]
    use super::{generation::plan as generation, search::guide as score};
    #[cfg(test)]
    pub mod guidance;
    #[cfg(test)]
    #[allow(dead_code, clippy::all)]
    pub mod rt;
}

pub use calls::{CallFailure, CallObservation, CallTestReport};
pub use coverage::CodeCoverage;
pub use generation::Generation;
#[doc(hidden)]
pub use project::WorkspaceMethod;
pub use report::{
    Class, Edition, Failure, Kind, Method, MethodRun, MethodStatus, Status, TestReport, TestTarget,
};

use crate::{Error, Scope, Verifier};
use std::{collections::BTreeSet, time::Instant};

/// Test controls. The program runs in a private temporary workspace with an
/// empty environment. Functions that use files or the network are refused,
/// but this is not a sandbox.
#[derive(Debug, Clone)]
pub struct Tester {
    /// Different inputs each function must run after `requires`. Default 1000.
    /// A run that finds fewer does not count, unless it tried every input.
    /// Sampling stops after at most 20 times this many attempts. An
    /// enumeration or boundary probes can run more than this minimum.
    pub cases: usize,
    /// How many of these inputs Miri repeats for unsafe code. Default 100.
    pub miri_cases: usize,
    /// Changes which inputs run. Default 0, so repeated runs are identical.
    pub seed: u64,
    /// The edition for the source. Default 2024. Use the one of the package
    /// that contains it, because the same code can behave differently.
    pub edition: Edition,
    /// Run only this recorded input. Needs exactly one selected function.
    /// Same-file callers retain their earlier test recordings even when
    /// they now qualify for proof. Replay and prove them separately.
    pub replay: Option<String>,
    /// Prove the functions that Lean can check, after the tests pass.
    pub prove: bool,
    /// Measure native generated inputs using the active compiler's LLVM tools.
    /// After required checks, repeat successful native explorations within
    /// the remaining time. Subject and contract side effects can repeat.
    /// Excludes Miri, replays, shrinking, call guards and registered scenarios.
    pub coverage: bool,
    /// Time limit, workspace and verbosity, with the same meaning as for proofs.
    pub verifier: Verifier,
}

impl Default for Tester {
    fn default() -> Self {
        Self {
            cases: 1000,
            miri_cases: 100,
            seed: 0,
            edition: Edition::default(),
            replay: None,
            prove: false,
            coverage: false,
            verifier: Verifier::default(),
        }
    }
}

/// One function recorded by `cargo verificable init --test`.
#[derive(Debug, Clone, Copy)]
pub struct Pin<'a> {
    /// Name as reported in [`TestTarget::name`].
    pub name: &'a str,
    /// The methods its classes required. Empty means that Lean proves it.
    pub methods: &'a [Method],
    /// The original attributes and signature through the opening brace.
    pub header: &'a str,
    /// What the contract depends on, as reported in [`TestTarget::uses`].
    pub uses: &'a [&'a str],
}

impl Tester {
    /// List what [`Self::test`] would do, without running anything. Tested
    /// functions are `incomplete` here and provable ones `proof_required`.
    /// A named proof includes its transitive helpers, each with its own header.
    pub fn plan(&self, source: &str, function: Option<&str>) -> Result<TestReport, Error> {
        let selection = generic::Selection::new(function)?;
        let file = analyze::selected(source, &selection)?;
        self.prepare(&file, selection.name(), false)
            .map(|(report, _)| report)
    }

    fn prepare<'a>(
        &self,
        file: &'a analyze::File,
        function: Option<&str>,
        sample: bool,
    ) -> Result<(TestReport, Vec<&'a analyze::Function>), Error> {
        // A saved counterexample may predate proof support for this function
        // or method. A replay must still test exactly one recorded input.
        let replay_target = self.replay.is_some()
            && function.is_some_and(|name| file.scan.targets.iter().any(|t| t.name == name));
        if replay_target && self.prove {
            return Err(Error::Input(
                "choose either replay or proof for a proof target".into(),
            ));
        }
        let sample = sample || replay_target;
        // Pin and report the same definitions the proof actually needs.
        // An explicit sample or recording still runs one function.
        let dependencies = function
            .filter(|name| !sample && file.scan.calls.contains_key(*name))
            .map(|root| crate::input::calls::reachable(root, &file.scan.calls));
        let named = |f: &&analyze::Function| {
            function.is_none_or(|name| f.name == name)
                || dependencies
                    .as_ref()
                    .is_some_and(|d| d.contains(f.name.as_str()))
        };
        let mut selected: Vec<_> = file.functions.iter().filter(named).collect();
        // `Type::method` can also be the name of a function inside another.
        if function.is_some() && selected.iter().any(|f| f.callable) {
            selected.retain(|f| f.callable);
        }
        if selected.is_empty() {
            return Err(Error::Input(match function {
                Some(name) => format!("no function named {name}"),
                None => "no functions to test".into(),
            }));
        }
        let report = TestReport {
            scope: if function.is_some() {
                Scope::Function
            } else {
                Scope::File
            },
            seed: self.seed,
            edition: self.edition,
            targets: selected
                .iter()
                .map(|f| report::target(f, file, sample))
                .collect(),
            error: None,
            file_verified: false,
            code_coverage: None,
        };
        Ok((report, selected))
    }

    /// Test one function or every function outside the proof language.
    /// `Err` means the request itself is invalid. Test results, including
    /// failures and timeouts, are in the report.
    pub fn test(&self, source: &str, function: Option<&str>) -> Result<TestReport, Error> {
        self.test_selected(source, function, false)
    }

    /// Run property tests on a single function even when it is eligible for
    /// proof. This keeps the test method fixed across implementation edits.
    /// The result never satisfies a proof or a registered proof requirement.
    pub fn sample(&self, source: &str, function: &str) -> Result<TestReport, Error> {
        if self.prove {
            return Err(Error::Input("choose either sampling or proof".into()));
        }
        self.test_selected(source, Some(function), true)
    }

    fn test_selected(
        &self,
        source: &str,
        function: Option<&str>,
        sample: bool,
    ) -> Result<TestReport, Error> {
        let start = Instant::now();
        let selection = generic::Selection::new(function)?;
        let function = selection.name();
        let mut tester = self.clone();
        if let (generic::Selection::Concrete(call), Some(token)) = (&selection, &self.replay) {
            tester.replay = Some(generic::choices(&call.name, token)?.to_owned());
        }
        tester.validate(function)?;
        let file = analyze::selected(source, &selection)?;
        tester.test_file(source, &file, function, start, sample)
    }

    fn validate(&self, function: Option<&str>) -> Result<(), Error> {
        if self.cases == 0 || self.miri_cases == 0 {
            return Err(Error::Input("at least one input is required".into()));
        }
        if let Some(token) = &self.replay
            && (function.is_none() || harness::choices::decode(token).is_none())
        {
            return Err(Error::Input(
                "a replay needs one function and the token a failure printed".into(),
            ));
        }
        Ok(())
    }

    fn test_file(
        &self,
        source: &str,
        file: &analyze::File,
        function: Option<&str>,
        start: Instant,
        sample: bool,
    ) -> Result<TestReport, Error> {
        let reusable = self.replay.is_none()
            && !self.coverage
            && self.verifier.keep.is_none()
            && self.verifier.reuse_dependencies;
        crate::incremental::automatic(reusable, || {
            let inputs = self.prepare(file, function, sample)?;
            Ok(self.run_prepared(source, file, function, start, sample, inputs))
        })
    }

    fn run_prepared(
        &self,
        source: &str,
        file: &analyze::File,
        function: Option<&str>,
        start: Instant,
        sample: bool,
        inputs: (TestReport, Vec<&analyze::Function>),
    ) -> TestReport {
        self.run_required(source, file, function, start, sample, inputs, None)
    }

    // A project defers all optional work until every file, proof and
    // registered scenario has had its share of the single deadline.
    #[allow(clippy::too_many_arguments)]
    fn run_required(
        &self,
        source: &str,
        file: &analyze::File,
        function: Option<&str>,
        start: Instant,
        sample: bool,
        (mut report, selected): (TestReport, Vec<&analyze::Function>),
        deferred: Option<&coverage::Session>,
    ) -> TestReport {
        let with = |report: &TestReport, status| -> Vec<usize> {
            let targets = report.targets.iter().enumerate();
            targets
                .filter(|(_, t)| t.status == status)
                .map(|(i, _)| i)
                .collect()
        };
        let runnable = with(&report, Status::Incomplete);
        let work = (!runnable.is_empty()).then(|| {
            incremental::Work::new(self, source, file, &selected, runnable, &mut report, sample)
        });
        let finish = |report: &mut TestReport| {
            if let Some(work) = &work {
                generic::finish(report);
                if report.error.is_none() {
                    work.store(report);
                }
            }
            let provable = with(report, Status::ProofRequired);
            if !provable.is_empty() {
                self.prove(
                    source,
                    file,
                    function,
                    start,
                    work.is_some(),
                    report,
                    &provable,
                );
            }
        };
        let immediate = self.coverage && deferred.is_none();
        if let Some(work) = work.as_ref().filter(|w| !w.is_empty()) {
            let result = self.verifier.workspace(start, |runner| {
                let coverage =
                    (immediate && self.replay.is_none()).then(|| coverage::Session::new(file));
                if let Err(error) = self.execute(
                    source,
                    file,
                    runner,
                    &selected,
                    (work, deferred.or(coverage.as_ref())),
                    &mut report,
                ) {
                    report.error = Some(error);
                }
                let Some(session) = coverage else {
                    return Ok(false);
                };
                // Settle the original test and proof results before even
                // looking for LLVM. A file can reuse its private build here.
                finish(&mut report);
                session.measure(self, source, start, Some(runner), &mut report);
                report.finish_coverage();
                Ok(true)
            });
            match result {
                Ok(true) => return report,
                Ok(false) => {}
                Err(error) => report.error = Some(error),
            }
        }
        finish(&mut report);
        if immediate {
            if self.replay.is_some() {
                report.exclude_coverage("replay does not generate inputs");
            } else {
                report.finish_coverage();
            }
        }
        report
    }

    /// Check that the source still matches the registration, then test and
    /// prove everything in it. Accept exit codes 0 and 6 of the report.
    pub fn check_registered(
        &self,
        source: &str,
        function: Option<&str>,
        pins: &[Pin<'_>],
    ) -> Result<TestReport, Error> {
        let changed = |what: String| {
            Err(Error::Input(format!(
                "{what} changed after registration. Review it, delete the generated test and run cargo verificable init --test again"
            )))
        };
        let plan = self.plan(source, function)?;
        for target in &plan.targets {
            let same = |pin: &Pin<'_>| {
                pin.name == target.name
                    && pin.methods == target.required()
                    && target.status != Status::Unsupported
            };
            if !pins.iter().any(same) {
                return changed(format!("the way to check {}", target.name));
            }
            let header = |pin: &Pin<'_>| {
                pin.name == target.name
                    && pin.header.ends_with('{')
                    && source[target.start..target.end].starts_with(pin.header)
            };
            if !pins.iter().any(header) {
                return changed(format!("the contract or signature of {}", target.name));
            }
        }
        for target in &plan.targets {
            let pin = pins.iter().find(|pin| pin.name == target.name);
            let pinned: BTreeSet<&str> = pin.iter().flat_map(|pin| pin.uses).copied().collect();
            let uses: BTreeSet<&str> = target.uses.iter().map(String::as_str).collect();
            // Prefer the new text over one that is not needed any more.
            let mut differing = uses.difference(&pinned).chain(pinned.difference(&uses));
            if let Some(text) = differing.next() {
                let lines = text.lines().map(str::trim);
                let first = lines
                    .clone()
                    .find(|l| !l.starts_with("//") && !l.starts_with('#'));
                let shown = first.or(lines.clone().next()).unwrap_or_default();
                return changed(format!(
                    "the contract of {}, which uses `{shown}`,",
                    target.name
                ));
            }
        }
        if plan.targets.len() != pins.len() {
            return changed("the list of functions".into());
        }
        let tester = Self {
            prove: true,
            replay: None,
            ..self.clone()
        };
        tester.test(source, function)
    }
}
