//! Run contracts as property-based tests on functions outside the proof
//! language. A [`Status::Tested`] function passed on the inputs that were
//! tried. It is never a proof, and a function that Lean could prove is
//! reported as [`Status::ProofRequired`] instead of being tested.
//!
//! Unlike a proof, a test executes the code. Only test sources you trust.
mod analyze;
mod contract;
mod program;
mod prove;
mod report;
mod run;
mod types;

#[cfg(test)]
mod tests;

/// Compiled into the generated programs. The parent uses the same encoding.
mod harness {
    #[allow(dead_code)]
    pub mod choices;
    #[cfg(test)]
    #[allow(dead_code, clippy::all)]
    pub mod rt;
}

pub use report::{
    Class, Failure, Kind, Method, MethodRun, MethodStatus, Status, TestReport, TestTarget,
};

use crate::{Error, Scope, Verifier};
use run::{Executable, Finding};
use std::time::Instant;

/// Test controls. The program runs in a private temporary workspace with an
/// empty environment. It can still use the file system and the network.
#[derive(Debug, Clone)]
pub struct Tester {
    /// Different inputs each function must run after `requires`. Default 1000.
    /// A run that finds fewer does not count, unless it tried every input.
    pub cases: usize,
    /// How many of these inputs Miri repeats for unsafe code. Default 100.
    pub miri_cases: usize,
    /// Changes which inputs run. Default 0, so repeated runs are identical.
    pub seed: u64,
    /// Run only this recorded input. Needs exactly one selected function.
    pub replay: Option<String>,
    /// Prove the functions that Lean can check, after the tests pass.
    pub prove: bool,
    /// Time limit, workspace and verbosity, with the same meaning as for proofs.
    pub verifier: Verifier,
}

impl Default for Tester {
    fn default() -> Self {
        Self {
            cases: 1000,
            miri_cases: 100,
            seed: 0,
            replay: None,
            prove: false,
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
}

impl Tester {
    /// List what [`Self::test`] would do, without running anything. Tested
    /// functions are `incomplete` here and provable ones `proof_required`.
    pub fn plan(&self, source: &str, function: Option<&str>) -> Result<TestReport, Error> {
        let file = analyze::analyze(source)?;
        self.prepare(&file, function).map(|(report, _)| report)
    }

    fn prepare<'a>(
        &self,
        file: &'a analyze::File,
        function: Option<&str>,
    ) -> Result<(TestReport, Vec<&'a analyze::Function>), Error> {
        let selected: Vec<_> = file
            .functions
            .iter()
            .filter(|f| function.is_none_or(|name| f.name == name))
            .collect();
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
            targets: selected.iter().map(|f| report::target(f, file)).collect(),
            error: None,
            file_verified: function.is_none() && file.scan.scope == Scope::File,
        };
        Ok((report, selected))
    }

    /// Test one function or every function outside the proof language.
    /// `Err` means the request itself is invalid. Test results, including
    /// failures and timeouts, are in the report.
    pub fn test(&self, source: &str, function: Option<&str>) -> Result<TestReport, Error> {
        let start = Instant::now();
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
        let file = analyze::analyze(source)?;
        let (mut report, selected) = self.prepare(&file, function)?;
        let with = |report: &TestReport, status| -> Vec<usize> {
            let targets = report.targets.iter().enumerate();
            targets
                .filter(|(_, t)| t.status == status)
                .map(|(i, _)| i)
                .collect()
        };
        let runnable = with(&report, Status::Incomplete);
        if !runnable.is_empty() {
            let functions: Vec<_> = runnable.iter().map(|&i| selected[i]).collect();
            let program = program::generate(source, &file, &functions)?;
            let result = self.verifier.workspace(start, |runner| {
                let executable = program.build(runner)?;
                let program = Executable {
                    runner,
                    program: executable,
                    seed: self.seed,
                    lines: program.lines,
                    miri: Default::default(),
                };
                self.execute(&mut report, &runnable, &program)
            });
            report.error = result.err();
        }
        let provable = with(&report, Status::ProofRequired);
        if !provable.is_empty() {
            let tested = !runnable.is_empty();
            self.prove(
                source,
                &file,
                function,
                start,
                tested,
                &mut report,
                &provable,
            );
        }
        Ok(report)
    }

    fn execute(
        &self,
        report: &mut TestReport,
        runnable: &[usize],
        program: &Executable<'_>,
    ) -> Result<(), Error> {
        for (index, &i) in runnable.iter().enumerate() {
            let target = &mut report.targets[i];
            let mut finding = match &self.replay {
                Some(token) => program.replay(Method::Pbt, index, token),
                None => program.explore(index, self.cases),
            };
            let interpret = target.methods.iter().any(|m| m.method == Method::Miri);
            target.methods.clear();
            if interpret && finding.error.is_none() {
                let miri = self.interpret(program, index, &mut finding);
                target.methods.push(finding.run);
                // Undefined behavior explains what the native run saw.
                finding = Finding {
                    failure: miri.failure.or(finding.failure),
                    ..miri
                };
            }
            target.methods.push(finding.run);
            target.failure = finding.failure;
            let any = |status| target.methods.iter().any(|m| m.status == status);
            target.status = if any(MethodStatus::TimedOut) {
                Status::TimedOut
            } else if target.failure.is_some() {
                Status::Failed
            } else if target.missing().is_empty() {
                Status::Tested
            } else {
                Status::Incomplete
            };
            if let Some(error) = finding.error {
                return Err(error);
            }
        }
        Ok(())
    }

    fn interpret(&self, program: &Executable<'_>, index: usize, native: &mut Finding) -> Finding {
        let token = match (&native.failure, &self.replay) {
            (Some(failure), _) => &failure.replay,
            (None, Some(token)) => token,
            (None, None) => return program.interpret(index, native, self.miri_cases),
        };
        let mut miri = program.replay(Method::Miri, index, token);
        match (&native.failure, &mut miri.failure) {
            (Some(native), Some(failure)) => failure.shrunk = native.shrunk,
            (Some(_), None) => {
                miri.run.status = MethodStatus::Skipped;
                miri.run.reason = Some("the native test already failed".into());
            }
            _ => {}
        }
        miri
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
            let methods: Vec<_> = target.methods.iter().map(|m| m.method).collect();
            let same = |pin: &Pin<'_>| {
                pin.name == target.name
                    && pin.methods == methods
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
