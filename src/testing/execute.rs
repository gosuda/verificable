//! Build the test programs and run every required method of each function.
use super::{
    Failure, Generation, Kind, MethodRun, MethodStatus, Status, TestReport, TestTarget, Tester,
    analyze::{File, Function},
    asynchronous,
    calls::Events,
    coverage,
    incremental::Work,
    program::{self, Flavor, Program},
    report::Method,
    run::Executable,
};
use crate::{Error, process::Runner};
use std::{fs, path::PathBuf};

/// A method that still has to run. The others already have a reason.
fn pending(run: &MethodRun) -> bool {
    run.status == MethodStatus::Missing && run.reason.is_none()
}

impl Tester {
    pub(super) fn execute(
        &self,
        source: &str,
        file: &File,
        runner: &Runner<'_>,
        selected: &[&Function],
        work: &Work,
        report: &mut TestReport,
    ) -> Result<(), Error> {
        fs::create_dir(runner.dir.join("run"))?;
        let coverage =
            (self.coverage && self.replay.is_none()).then(|| coverage::Session::new(file, runner));
        let compile = |program: &Program| -> Result<Executable<'_>, Error> {
            if let Some(session) = &coverage {
                let (path, build) = session.compile(runner, program)?;
                let mut native = self.executable(runner, program, path);
                native.coverage = Some(build);
                Ok(native)
            } else {
                Ok(self.executable(runner, program, program.compile(runner)?))
            }
        };
        let (tokio, tasks): (Vec<usize>, Vec<usize>) = work
            .tasks
            .iter()
            .partition(|&&i| selected[i].plan.as_ref().is_ok_and(|p| p.real_tokio()));
        let generate = |indices: &[usize], flavor| {
            let functions: Vec<_> = indices.iter().map(|&i| selected[i]).collect();
            if flavor == Flavor::Direct {
                program::generate_with_hints(
                    file,
                    &functions,
                    flavor,
                    self.edition,
                    &work.hints,
                    None,
                )
            } else {
                program::generate(source, file, &functions, flavor, self.edition)
            }
        };
        if !work.direct.is_empty() {
            let program = generate(&work.direct, Flavor::Direct)?;
            confirm(program.prepare(runner)?)?;
            let native = compile(&program)?;
            for (index, &i) in work.direct.iter().enumerate() {
                self.check(&mut report.targets[i], index, &native, &native)?;
            }
        }
        if !tokio.is_empty() {
            let program = generate(&tokio, Flavor::Tokio)?;
            let mut unavailable = |reason: String| {
                let reason = asynchronous::advise(reason);
                for &i in &tokio {
                    for run in &mut report.targets[i].methods {
                        if run.method == Method::Pbt && pending(run) {
                            run.reason = Some(reason.clone());
                        }
                    }
                }
            };
            match program.prepare(runner)? {
                Ok(()) => {
                    // A build error can come from any of the functions in
                    // this program. Preserve the tool error and keep its
                    // private output out of the machine-readable reason.
                    let native = compile(&program).inspect_err(|error| {
                        if matches!(error, Error::Tool { .. }) {
                            unavailable("the isolated Tokio test program did not compile. Check the build diagnostics for the source and contracts".into());
                        }
                    })?;
                    for (index, &i) in tokio.iter().enumerate() {
                        self.check(&mut report.targets[i], index, &native, &native)?;
                    }
                }
                Err(reason) => unavailable(format!(
                    "the pinned Tokio 1.55.1 runtime could not be prepared: {reason}"
                )),
            }
        }
        if tasks.is_empty() {
            return Ok(());
        }

        let needs = |report: &TestReport, methods: &[Method]| {
            tasks
                .iter()
                .flat_map(|&i| &report.targets[i].methods)
                .any(|run| methods.contains(&run.method) && pending(run))
        };
        let mut native = None;
        if needs(report, &[Method::Schedules, Method::Cancellation]) {
            let program = generate(&tasks, Flavor::Shuttle)?;
            match program.prepare(runner)? {
                Ok(()) => native = Some(compile(&program)?),
                // Single calls still run. Never claim that the order varied.
                Err(reason) => {
                    for &i in &tasks {
                        for run in &mut report.targets[i].methods {
                            if matches!(run.method, Method::Schedules | Method::Cancellation)
                                && pending(run)
                            {
                                run.reason = Some(format!(
                                    "the pinned shuttle 0.9.12 could not be downloaded: {reason}"
                                ));
                            }
                        }
                    }
                }
            }
        }
        let mut plain = None;
        if native.is_none() || needs(report, &[Method::Miri]) {
            let program = generate(&tasks, Flavor::Plain)?;
            confirm(program.prepare(runner)?)?;
            // Miri compiles it itself. Only the names and values of a
            // failing input come from a native program.
            plain = Some(match &native {
                None => compile(&program)?,
                Some(native) => self.executable(runner, &program, native.program.clone()),
            });
        }
        let Some(first) = native.as_ref().or(plain.as_ref()) else {
            return Ok(());
        };
        let interpreted = plain.as_ref().unwrap_or(first);
        for (index, &i) in tasks.iter().enumerate() {
            let target = &mut report.targets[i];
            self.check(target, index, first, interpreted)?;
            let waits = |f: &Function| {
                let overlap = f.plan.as_ref().ok().and_then(|plan| plan.overlap.as_ref());
                overlap.is_none_or(|overlap| overlap.waits)
            };
            conclude(target, waits(selected[i]));
        }
        Ok(())
    }

    pub(super) fn direct<'a>(
        &self,
        runner: &'a Runner<'a>,
        program: &Program,
    ) -> Result<Executable<'a>, Error> {
        confirm(program.prepare(runner)?)?;
        Ok(self.executable(runner, program, program.compile(runner)?))
    }

    fn executable<'a>(
        &self,
        runner: &'a Runner<'a>,
        program: &Program,
        compiled: PathBuf,
    ) -> Executable<'a> {
        Executable {
            runner,
            dir: program.dir(runner),
            program: compiled,
            overlapping: program.overlapping(),
            seed: self.seed,
            lines: program.lines,
            coverage: None,
            miri: Default::default(),
        }
    }

    /// Run the methods of one function. `interpreted` is the program that
    /// Miri can run. It holds the same functions as `native`.
    pub(super) fn check(
        &self,
        target: &mut TestTarget,
        index: usize,
        native: &Executable<'_>,
        interpreted: &Executable<'_>,
    ) -> Result<Option<Events>, Error> {
        let replay = self
            .replay
            .as_deref()
            .map(|token| (native.method(token), token));
        let mut accepted = Vec::new();
        let mut exhaustive = true;
        let mut error = None;
        let mut local = false;
        let mut calls = None;
        let before = native
            .coverage
            .as_ref()
            .and_then(|build| build.before(native.runner));
        for run in &mut target.methods {
            if run.method == Method::Miri || !pending(run) {
                continue;
            }
            if target.failure.is_some() || error.is_some() {
                run.status = match error {
                    Some(_) => MethodStatus::Missing,
                    None => MethodStatus::Skipped,
                };
                run.reason = Some("an earlier method did not pass".into());
                continue;
            }
            let finding = match replay {
                Some((method, token)) if method == run.method => {
                    native.replay(method, index, token)
                }
                Some(_) => {
                    run.reason = Some("only the recorded input ran".into());
                    continue;
                }
                None => native.explore(run.method, index, self.cases),
            };
            exhaustive &= finding.run.exhaustive;
            local |= finding.local;
            accepted.extend(finding.accepted);
            *run = finding.run;
            target.failure = finding.failure;
            calls = finding.calls;
            error = finding.error;
        }
        if let Some(build) = &native.coverage {
            target.code_coverage = Some(build.finish(native, index, target, before));
        }
        if target.generation.is_some() && target.methods.iter().all(|run| run.guided == 0) {
            target.generation = Some(Generation::Filter);
        }
        let miri = target.methods.iter_mut().find(|m| m.method == Method::Miri);
        let slow = |f: &Failure| f.kind == Kind::TimedOut;
        if let Some(run) = miri
            && pending(run)
            && error.is_none()
        {
            // Miri is slower, so it would not finish either.
            if target.failure.as_ref().is_some_and(slow) {
                run.status = MethodStatus::Skipped;
                run.reason = Some("the native test already failed".into());
                settle(target);
                return Ok(calls);
            }
            let token = target.failure.as_ref().map(|f| f.replay.as_str());
            let mut finding = match token.or(self.replay.as_deref()) {
                Some(token) => interpreted.replay(Method::Miri, index, token),
                None => interpreted.interpret(index, &accepted, exhaustive, self.miri_cases),
            };
            match (&target.failure, &mut finding.failure) {
                // Undefined behavior explains what the native run saw.
                (Some(native), Some(failure)) => failure.shrunk = native.shrunk,
                (Some(_), None) if finding.error.is_none() => {
                    finding.run.status = MethodStatus::Skipped;
                    finding.run.reason = Some("the native test already failed".into());
                }
                _ => {}
            }
            *run = finding.run;
            target.failure = finding.failure.or(target.failure.take());
            error = finding.error;
        }
        if local {
            let note = "its future is not Send, so calls only switched at an .await";
            target.notes.push(note.into());
        }
        settle(target);
        error.map_or(Ok(calls), Err)
    }
}

fn confirm(prepared: Result<(), String>) -> Result<(), Error> {
    prepared.map_err(Error::Evidence)
}

fn settle(target: &mut TestTarget) {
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
}

/// Calls on one thread that never wait cannot overlap, which is only known
/// after the compiler decided whether the future is Send.
fn conclude(target: &mut TestTarget, waits: bool) {
    let local = target.notes.iter().any(|note| note.contains("not Send"));
    for run in &mut target.methods {
        if run.method == Method::Schedules
            && run.status == MethodStatus::Missing
            && run.orders == Some(0)
            && local
            && !waits
        {
            run.status = MethodStatus::NotApplicable;
            run.orders = None;
            run.reason =
                Some("its future is not Send and never waits, so calls cannot overlap".into());
        }
    }
    settle(target);
}
