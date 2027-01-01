//! Collect only profiles of native exploration. The subject starts in a
//! private directory with an empty environment, so rustc's profiler writes
//! default_<module>_<pid>.profraw there, regardless of LLVM_PROFILE_FILE in
//! the caller. A failing exploration shrinks in the same process. Discard
//! that entire profile rather than attributing those visits to generation.
use super::{CodeCoverage, State, mapping::Source};
use crate::{
    Error,
    process::Runner,
    testing::{
        Kind, Method, MethodStatus, TestTarget, analyze::File, program::Program, run::Executable,
    },
};
use std::{
    collections::BTreeSet,
    env::consts::EXE_SUFFIX,
    fs,
    path::{Path, PathBuf},
};

const INSTALL: &str = "install matching llvm-profdata and llvm-cov for the active compiler with `rustup component add llvm-tools-preview`";
const LOST: &str = "missing or ambiguous LLVM profile for the generated inputs";
const INVALID: &str = "LLVM could not map the profile to this function's original source";
const TIMEOUT: &str = "coverage collection timed out";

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

pub(in crate::testing) struct Session {
    tools: Option<Tools>,
    source: Source,
}

impl Session {
    pub fn new(file: &File, runner: &Runner<'_>) -> Self {
        Self {
            tools: Tools::discover(runner),
            source: Source::new(file),
        }
    }

    pub fn compile(
        &self,
        runner: &Runner<'_>,
        program: &Program,
    ) -> Result<(PathBuf, Build<'_>), Error> {
        let reason = if let Some(tools) = &self.tools {
            if let Ok(path) = program.instrument(runner) {
                return Ok((path, Build(Ok((tools, &self.source)))));
            }
            "the coverage build failed. Ran the ordinary test program instead"
        } else {
            INSTALL
        };
        // An instrumentation problem must not turn an ordinary test into a
        // tool failure. If that build fails too, return its usual diagnostic.
        Ok((program.compile(runner)?, Build(Err(reason))))
    }
}

pub(in crate::testing) struct Build<'a>(Result<(&'a Tools, &'a Source), &'static str>);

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

fn generated_profiles(
    run: &Path,
    before: Option<BTreeSet<PathBuf>>,
    expected: usize,
) -> Option<Vec<PathBuf>> {
    let new: Vec<_> = profiles(run)?.difference(&before?).cloned().collect();
    (new.len() == expected).then_some(new)
}

impl Build<'_> {
    pub fn before(&self, runner: &Runner<'_>) -> Option<BTreeSet<PathBuf>> {
        self.0.ok()?;
        profiles(&runner.dir.join("run"))
    }

    pub fn finish(
        &self,
        executable: &Executable<'_>,
        index: usize,
        target: &TestTarget,
        before: Option<BTreeSet<PathBuf>>,
    ) -> Box<CodeCoverage> {
        use State::*;
        let missing = |state, reason| Box::new(CodeCoverage::missing(state, reason));
        if let Some(failure) = &target.failure {
            let reason = match failure.kind {
                Kind::Crashed | Kind::UndefinedBehavior => "the native test program crashed",
                Kind::TimedOut => "the native test timed out",
                _ => "the test failed. Discarded its profile to exclude shrinking and confirmation",
            };
            return missing(Incomplete, reason);
        }
        let mut methods = Vec::new();
        for run in &target.methods {
            if matches!(run.method, Method::Miri | Method::Dst)
                || run.status == MethodStatus::NotApplicable
            {
                continue;
            }
            match run.status {
                MethodStatus::TimedOut => return missing(Incomplete, "the native test timed out"),
                MethodStatus::Passed if run.inputs > 0 => methods.push(run.method),
                MethodStatus::Missing
                    if run.method == Method::Pbt && run.inputs == 0 && run.filtered > 0 =>
                {
                    return missing(NotRun, "requires rejected the generated inputs");
                }
                _ => return missing(Incomplete, "a required native test method did not complete"),
            }
        }
        if methods.is_empty() {
            return missing(NotRun, "no native generated input ran");
        }
        let (tools, source) = match self.0 {
            Ok(pair) => pair,
            Err(reason) => return missing(Unavailable, reason),
        };
        let Some(new) =
            generated_profiles(&executable.runner.dir.join("run"), before, methods.len())
        else {
            return missing(Incomplete, LOST);
        };
        let data = match tools.export(executable, index, &new) {
            Ok(data) => data,
            Err(Error::Timeout(_)) => return missing(Incomplete, TIMEOUT),
            Err(_) => return missing(Incomplete, INVALID),
        };
        match source.read(&data, &executable.dir, target) {
            Some(hits) => Box::new(CodeCoverage::measured(methods, hits)),
            None => missing(Incomplete, INVALID),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn require_a_fresh_profile_per_method_and_ignore_earlier_runs() {
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path();
        let before = profiles(run);
        assert!(generated_profiles(run, before.clone(), 1).is_none());
        for name in ["default_1_1.profraw", "default_1_2.profraw"] {
            fs::write(run.join(name), []).unwrap();
        }
        assert!(generated_profiles(run, before, 1).is_none());
        let before = profiles(run);
        let new = run.join("default_1_3.profraw");
        fs::write(&new, []).unwrap();
        assert_eq!(generated_profiles(run, before, 1), Some(vec![new]));
    }
}
