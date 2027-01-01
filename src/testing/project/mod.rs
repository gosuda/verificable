//! Discover the files of the selected Cargo packages, then run the existing
//! file checker sequentially with one time budget.
mod cargo;
mod check;
pub use check::WorkspaceMethod;
mod dst;
mod modules;

use super::{
    TestReport, Tester, analyze, coverage,
    dst::{Options, Replay},
};
use crate::{Error, Scope, workspace::canonical};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

pub(super) fn corpus_command(
    runner: &crate::process::Runner<'_>,
    package: &str,
    name: &str,
    engine: &str,
    edition: &str,
) -> Result<Option<impl Fn(&Path) -> std::process::Command + use<>>, Error> {
    let root = canonical(Path::new("."))?;
    let suites = cargo::roots(&root, runner)?.suites;
    let mut found = suites.into_iter().filter(|s| s.package == package);
    let (Some(suite), None) = (found.next(), found.next()) else {
        return Ok(None);
    };
    suite.corpus_command(runner, name, engine, edition)
}

impl Tester {
    /// The CLI consumes this iterator once, in order. Even a file with no
    /// targets has an entry, so the command can distinguish it from a read
    /// error and from a file it could not start before the timeout.
    #[doc(hidden)]
    pub fn project_files(
        &self,
        directory: &Path,
    ) -> Result<impl Iterator<Item = (PathBuf, TestReport)> + '_, Error> {
        self.project_checks(directory, Options::default())
    }

    #[doc(hidden)]
    pub fn project_checks(
        &self,
        directory: &Path,
        options: Options,
    ) -> Result<impl Iterator<Item = (PathBuf, TestReport)> + '_, Error> {
        let start = Instant::now();
        self.validate(None)?;
        if self.verifier.keep.is_some() {
            return Err(Error::Input("--keep requires a file".into()));
        }
        let dir = canonical(directory)?;
        let replay = options.replay.as_deref().map(Replay::decode).transpose()?;
        let reusable = replay.is_none()
            && self.replay.is_none()
            && !self.coverage
            && self.verifier.reuse_dependencies;
        let (project, snapshot) = crate::incremental::automatic(reusable, || {
            self.verifier.workspace(start, |runner| {
                let project = cargo::roots(&dir, runner)?;
                let snapshot = if self.coverage {
                    None
                } else {
                    dst::snapshot(runner, &project.suites, self, &options)
                };
                Ok((project, snapshot))
            })
        })?;
        let cargo::Project {
            mut roots,
            mut suites,
        } = project;
        if let Some(replay) = &replay {
            roots.clear();
            suites.retain(|suite| suite.package == replay.package);
            if suites.len() != 1 {
                return Err(Error::Input(
                    "DST replay needs its original package and test target".into(),
                ));
            }
        }
        let files = modules::collect(roots, start, self.verifier.timeout)?;
        let here = dir.clone();
        let scenarios = suites.into_iter().map(move |suite| {
            let path = suite
                .path
                .strip_prefix(&here)
                .unwrap_or(&suite.path)
                .to_owned();
            let mut report = crate::incremental::automatic(reusable, || {
                suite.run(self, start, &options, replay.as_ref(), snapshot.as_ref())
            });
            if self.coverage {
                report.exclude_coverage("registered scenarios are outside native file coverage");
            }
            (path, report, None)
        });
        let sources = files.into_iter().map(move |source| {
            let tester = Self {
                edition: source.edition,
                ..self.clone()
            };
            let path = source
                .path
                .strip_prefix(&dir)
                .unwrap_or(&source.path)
                .to_owned();
            let mut deferred = None;
            let test = || {
                if start.elapsed() >= tester.verifier.timeout {
                    return Err(Error::Timeout("project"));
                }
                let text = source.text?;
                let mut file = analyze::analyze(&text)?;
                source.modules.apply(&mut file);
                if file.functions.is_empty() {
                    return Ok(None);
                }
                if tester.coverage {
                    let inputs = tester.prepare(&file, None, false)?;
                    let session = coverage::Session::new(&file);
                    let report = tester.run_required(
                        &text,
                        &file,
                        None,
                        start,
                        false,
                        inputs,
                        Some(&session),
                    );
                    deferred = Some((text, session));
                    Ok(Some(report))
                } else {
                    tester.test_file(&text, &file, None, start, false).map(Some)
                }
            };
            let mut report = match test() {
                Ok(Some(report)) => report,
                other => TestReport {
                    scope: Scope::File,
                    seed: tester.seed,
                    edition: tester.edition,
                    targets: Vec::new(),
                    error: other.err(),
                    file_verified: false,
                    code_coverage: None,
                },
            };
            if start.elapsed() >= tester.verifier.timeout && report.exit_code() != 124 {
                report.error = Some(Error::Timeout("project"));
                report.file_verified = false;
            }
            (path, report, deferred)
        });
        let mut checks = sources.chain(scenarios);
        // Preserve streaming in ordinary mode. With coverage, no LLVM work
        // can consume the budget of later files or registered scenarios.
        let mut completed = Vec::new();
        if self.coverage {
            completed.extend(checks.by_ref());
        }
        Ok(completed
            .into_iter()
            .chain(checks)
            .map(move |(path, mut report, deferred)| {
                if let Some((source, session)) = deferred {
                    session.measure(self, &source, start, None, &mut report);
                }
                if self.coverage && report.code_coverage.is_none() {
                    report.finish_coverage();
                }
                (path, report)
            }))
    }
}
