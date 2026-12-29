//! Discover the files of the selected Cargo packages, then run the existing
//! file checker sequentially with one time budget.
mod cargo;
mod modules;

use super::{TestReport, Tester, analyze};
use crate::{Error, Scope, workspace::canonical};
use std::{
    path::{Path, PathBuf},
    time::Instant,
};

impl Tester {
    /// The CLI consumes this iterator once, in order. Even a file with no
    /// targets has an entry, so the command can distinguish it from a read
    /// error and from a file it could not start before the timeout.
    #[doc(hidden)]
    pub fn project_files(
        &self,
        directory: &Path,
    ) -> Result<impl Iterator<Item = (PathBuf, TestReport)> + '_, Error> {
        let start = Instant::now();
        self.validate(None)?;
        if self.verifier.keep.is_some() {
            return Err(Error::Input("--keep requires a file".into()));
        }
        let dir = canonical(directory)?;
        let roots = self
            .verifier
            .workspace(start, |runner| cargo::roots(&dir, runner))?;
        let files = modules::collect(roots, start, self.verifier.timeout)?;
        Ok(files.into_iter().map(move |source| {
            let tester = Self {
                edition: source.edition,
                ..self.clone()
            };
            let path = source
                .path
                .strip_prefix(&dir)
                .unwrap_or(&source.path)
                .to_owned();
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
                tester.test_file(&text, &file, None, start).map(Some)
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
                },
            };
            if start.elapsed() >= tester.verifier.timeout && report.exit_code() != 124 {
                report.error = Some(Error::Timeout("project"));
            }
            (path, report)
        }))
    }
}
