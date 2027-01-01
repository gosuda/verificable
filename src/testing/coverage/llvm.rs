//! Collect only profiles of native exploration. The subject starts in a
//! private directory with an empty environment, so rustc's profiler writes
//! `default_<module>_<pid>.profraw` there, regardless of `LLVM_PROFILE_FILE` in
//! the caller. Run the original methods first. Only their successful native
//! explorations may be measured, under the remainder of the same deadline.
use super::{CodeCoverage, State, mapping::Source};
use crate::{
    Error, dependencies,
    process::Runner,
    testing::{
        Kind, Method, MethodStatus, TestReport, TestTarget, Tester, analyze::File,
        program::Program, run::Executable,
    },
};
use std::{
    cell::RefCell,
    collections::BTreeSet,
    env::consts::EXE_SUFFIX,
    fs,
    path::{Path, PathBuf},
    time::Instant,
};

const INSTALL: &str = "install matching llvm-profdata and llvm-cov for the active compiler with `rustup component add llvm-tools-preview`";
const LOST: &str = "missing or ambiguous LLVM profile for the generated inputs";
const INVALID: &str = "LLVM could not map the profile to this function's original source";
const TIMEOUT: &str = "coverage collection timed out";
const DIFFERENT: &str =
    "the instrumented run did not reproduce the original input events and outcome";
const BUILD: &str = "the coverage build failed after the ordinary test program ran";

type Omission = (State, &'static str);

fn incomplete(error: Error) -> Omission {
    match error {
        Error::Timeout(_) => (State::Incomplete, TIMEOUT),
        _ => (State::Incomplete, INVALID),
    }
}

struct Tools {
    profdata: String,
    cov: String,
}

impl Tools {
    fn discover(runner: &Runner<'_>) -> Option<Self> {
        // Never select a possibly unrelated LLVM installation from PATH.
        let probe = |name: &str, stage, args: &[&str]| {
            runner.run(runner.dir, stage, name, args).ok()?;
            fs::read_to_string(runner.dir.join(format!("{stage}.log"))).ok()
        };
        let library = probe("rustc", "coverage-libdir", &["--print", "target-libdir"])?;
        let bin = Path::new(library.trim()).parent()?.join("bin");
        let profdata = bin.join(format!("llvm-profdata{EXE_SUFFIX}"));
        let cov = bin.join(format!("llvm-cov{EXE_SUFFIX}"));
        if !bin.is_absolute() || !profdata.is_file() || !cov.is_file() {
            return None;
        }
        let compiler = probe("rustc", "coverage-compiler", &["-vV"])?;
        let version = compiler
            .lines()
            .find_map(|l| l.strip_prefix("LLVM version: "))?;
        let check = |path: PathBuf, stage| {
            let tool = path.into_os_string().into_string().ok()?;
            let text = probe(&tool, stage, &["--version"])?;
            let reported = text
                .lines()
                .find_map(|l| l.trim().strip_prefix("LLVM version "))?;
            (reported.split('-').next()? == version).then_some(tool)
        };
        Some(Self {
            profdata: check(profdata, "coverage-profdata-version")?,
            cov: check(cov, "coverage-cov-version")?,
        })
    }

    fn export(
        &self,
        executable: &Executable<'_>,
        index: usize,
        profiles: &[PathBuf],
    ) -> Result<Vec<u8>, Error> {
        let runner = executable.runner;
        let directory = executable.dir.join("coverage").join(index.to_string());
        fs::create_dir_all(&directory)?;
        let mut inputs = Vec::new();
        for (number, profile) in profiles.iter().enumerate() {
            let name = format!("{number}.profraw");
            fs::rename(profile, directory.join(&name))?;
            inputs.push(name);
        }
        let mut merge = vec!["merge", "-sparse", "-o", "merged.profdata"];
        merge.extend(inputs.iter().map(String::as_str));
        runner.run(&directory, "coverage-merge", &self.profdata, &merge)?;
        let program = executable
            .program
            .to_str()
            .ok_or_else(|| Error::Evidence(INVALID.into()))?;
        runner.run(
            &directory,
            "coverage-export",
            &self.cov,
            &[
                "export",
                "--skip-expansions",
                "--instr-profile=merged.profdata",
                program,
            ],
        )?;
        let path = runner.dir.join("coverage-export.log");
        if fs::metadata(&path)?.len() > 64 * 1024 * 1024 {
            return Err(Error::Evidence(INVALID.into()));
        }
        fs::read(path).map_err(Error::from)
    }
}

// A project keeps generated source and event digests until its ordinary
// checks end. Never keep every file's build tree or its raw inputs alive.
pub(in crate::testing) struct Session {
    offset: usize,
    groups: RefCell<Vec<Group>>,
}

struct Group {
    program: Program,
    runs: Vec<Run>,
}

struct Run {
    // The program's local index and the corresponding target in the report.
    index: usize,
    target: usize,
    events: Vec<(Method, String)>,
}

pub(in crate::testing) struct Build<'a> {
    session: &'a Session,
    group: usize,
}

impl Build<'_> {
    pub fn record(&self, index: usize, method: Method, events: &str) {
        // Includes rejected attempts, the order of replay tokens and all
        // final counters. Matching seeds or input counts alone are weaker.
        let digest = dependencies::sha256(events.as_bytes());
        self.session.groups.borrow_mut()[self.group].runs[index]
            .events
            .push((method, digest));
    }
}

impl Session {
    pub fn new(file: &File) -> Self {
        Self {
            offset: file.offset,
            groups: RefCell::default(),
        }
    }

    pub fn register(&self, program: Program, indices: &[usize]) -> Build<'_> {
        let runs = indices
            .iter()
            .enumerate()
            .map(|(index, &target)| Run {
                index,
                target,
                events: Vec::new(),
            })
            .collect();
        let mut groups = self.groups.borrow_mut();
        let group = groups.len();
        groups.push(Group { program, runs });
        Build {
            session: self,
            group,
        }
    }

    // A single file can reuse its ordinary workspace. Project files take
    // turns in fresh workspaces so no build trees survive between checks.
    pub fn measure(
        self,
        tester: &Tester,
        source: &str,
        start: Instant,
        workspace: Option<&Runner<'_>>,
        report: &mut TestReport,
    ) {
        let expired = || start.elapsed() >= tester.verifier.timeout;
        let mut groups = self.groups.into_inner();
        // Only the final method status decides whether a schedule probe was
        // applicable. The compiler may have found a non-Send future.
        groups.retain_mut(|group| {
            group.runs.retain_mut(|run| {
                let target = &mut report.targets[run.target];
                if let Err((state, reason)) = run.select(target, source, expired()) {
                    target.code_coverage = Some(Box::new(CodeCoverage::missing(state, reason)));
                    return false;
                }
                true
            });
            !group.runs.is_empty()
        });
        if groups.is_empty() {
            return;
        }
        let mut collect = |runner: &Runner<'_>| {
            runner.remaining("coverage")?;
            if workspace.is_none() {
                fs::create_dir(runner.dir.join("run"))?;
            }
            let Some(tools) = Tools::discover(runner) else {
                runner.remaining("coverage")?;
                for group in &groups {
                    group.omit(report, (State::Unavailable, INSTALL));
                }
                return Ok(());
            };
            let mapping = Source::new(source, self.offset);
            for group in &groups {
                group.measure(
                    tester,
                    runner,
                    workspace.is_none(),
                    &tools,
                    &mapping,
                    report,
                );
            }
            Ok(())
        };
        let result = match workspace {
            Some(runner) => collect(runner),
            None => tester.verifier.workspace(start, collect),
        };
        if let Err(error) = result {
            let why = match error {
                Error::Timeout(_) => (State::Incomplete, TIMEOUT),
                _ => (State::Unavailable, "could not create a coverage workspace"),
            };
            for group in &groups {
                group.omit(report, why);
            }
        }
    }
}

impl Group {
    fn measure(
        &self,
        tester: &Tester,
        runner: &Runner<'_>,
        prepare: bool,
        tools: &Tools,
        source: &Source,
        report: &mut TestReport,
    ) {
        let path = match self.instrument(runner, prepare) {
            Ok(path) => path,
            Err(Error::Timeout(_)) => return self.omit(report, (State::Incomplete, TIMEOUT)),
            Err(_) => return self.omit(report, (State::Unavailable, BUILD)),
        };
        let native = tester.executable(runner, &self.program, path);
        for run in &self.runs {
            let target = &mut report.targets[run.target];
            let coverage = run
                .finish(&native, tester.cases, target, tools, source)
                .unwrap_or_else(|(state, reason)| CodeCoverage::missing(state, reason));
            target.code_coverage = Some(Box::new(coverage));
        }
    }

    fn instrument(&self, runner: &Runner<'_>, prepare: bool) -> Result<PathBuf, Error> {
        runner.remaining("coverage")?;
        if prepare {
            self.program.prepare(runner)?.map_err(Error::Evidence)?;
        }
        self.program.instrument(runner)
    }

    fn omit(&self, report: &mut TestReport, (state, reason): Omission) {
        for run in &self.runs {
            report.targets[run.target].code_coverage =
                Some(Box::new(CodeCoverage::missing(state, reason)));
        }
    }
}

fn profiles(run: &Path) -> Option<BTreeSet<PathBuf>> {
    let mut files = BTreeSet::new();
    for file in fs::read_dir(run).ok()? {
        let file = file.ok()?;
        let name = file.file_name();
        let name = name.to_str()?;
        if name.starts_with("default_")
            && name.ends_with(".profraw")
            && file.file_type().ok()?.is_file()
        {
            files.insert(file.path());
        }
    }
    Some(files)
}

fn generated_profile(run: &Path, before: &BTreeSet<PathBuf>) -> Option<PathBuf> {
    let after = profiles(run)?;
    let mut new = after.difference(before);
    let profile = new.next()?;
    new.next().is_none().then(|| profile.clone())
}

impl Run {
    fn select(&mut self, target: &TestTarget, source: &str, expired: bool) -> Result<(), Omission> {
        use State::*;
        if let Some(failure) = &target.failure {
            let reason = match failure.kind {
                _ if failure.method == Method::Miri => {
                    "Miri found a failure. No additional native run"
                }
                Kind::Crashed | Kind::UndefinedBehavior => "the native test program crashed",
                Kind::TimedOut => "the native test timed out",
                _ => "the test failed. Excluded shrinking and confirmation from coverage",
            };
            return Err((Incomplete, reason));
        }
        let mut methods = Vec::new();
        for run in &target.methods {
            if matches!(run.method, Method::Miri | Method::Dst)
                || run.status == MethodStatus::NotApplicable
            {
                continue;
            }
            match run.status {
                MethodStatus::TimedOut => return Err((Incomplete, "the native test timed out")),
                MethodStatus::Passed if run.inputs > 0 => methods.push(run.method),
                MethodStatus::Missing
                    if run.method == Method::Pbt && run.inputs == 0 && run.filtered > 0 =>
                {
                    return Err((NotRun, "requires rejected the generated inputs"));
                }
                _ => return Err((Incomplete, "a required native test method did not complete")),
            }
        }
        if methods.is_empty() {
            return Err((NotRun, "no native generated input ran"));
        }
        if expired {
            return Err((Incomplete, TIMEOUT));
        }
        if super::contracts::may_call_subject(source, target) {
            return Err((
                Incomplete,
                "contract calls cannot be separated from generated input coverage",
            ));
        }
        self.events.retain(|(method, _)| methods.contains(method));
        if self.events.iter().map(|(method, _)| *method).ne(methods) {
            return Err((Incomplete, "missing original input events"));
        }
        Ok(())
    }

    fn finish(
        &self,
        native: &Executable<'_>,
        cases: usize,
        target: &TestTarget,
        tools: &Tools,
        source: &Source,
    ) -> Result<CodeCoverage, Omission> {
        let run = native.runner.dir.join("run");
        let mut files = Vec::new();
        for (method, digest) in &self.events {
            native
                .runner
                .remaining("coverage-test")
                .map_err(incomplete)?;
            let before = profiles(&run).ok_or((State::Incomplete, LOST))?;
            match native.measure(*method, self.index, cases) {
                Ok(actual) if &actual == digest => {}
                Ok(_) => return Err((State::Incomplete, DIFFERENT)),
                Err(Error::Timeout(_)) => return Err((State::Incomplete, TIMEOUT)),
                Err(_) => {
                    return Err((
                        State::Incomplete,
                        "the instrumented test program did not complete",
                    ));
                }
            }
            files.push(generated_profile(&run, &before).ok_or((State::Incomplete, LOST))?);
        }
        let data = tools
            .export(native, self.index, &files)
            .map_err(incomplete)?;
        let hits = source
            .read(&data, &native.dir, target)
            .ok_or((State::Incomplete, INVALID))?;
        native.runner.remaining("coverage").map_err(incomplete)?;
        let methods = self.events.iter().map(|(method, _)| *method).collect();
        Ok(CodeCoverage::measured(methods, hits))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_a_fresh_profile_per_method_and_ignore_earlier_runs() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path();
        let before = profiles(run).unwrap();
        assert!(generated_profile(run, &before).is_none());
        for name in ["default_1_1.profraw", "default_1_2.profraw"] {
            fs::write(run.join(name), []).unwrap();
        }
        assert!(generated_profile(run, &before).is_none());
        let before = profiles(run).unwrap();
        let new = run.join("default_1_3.profraw");
        fs::write(&new, []).unwrap();
        assert_eq!(generated_profile(run, &before), Some(new));
    }
}
