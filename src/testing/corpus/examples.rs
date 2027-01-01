//! Private examples for safe, synchronous, direct file tests.
//!
//! A case belongs to the canonical source path, the reported function name
//! (including concrete generic arguments) and the Rust edition. Editing the
//! body, changing the seed or switching between direct testing and explicit
//! sampling keeps that identity. Moving a file gives it a new identity.
//!
//! [Database::run] retries saved choices against the supplied current source
//! before reading cached successes or generating inputs. A failure is checked
//! again in a separate process. New examples must reproduce the displayed
//! input, failure kind, message and result. A pass or stale input never meets
//! an input quota. Normal testing continues for targets without failures.
//!
//! ```
//! use std::fs;
//! use verificable::testing::{Tester, corpus::examples::Database};
//!
//! # fn main() -> Result<(), verificable::Error> {
//! # #[cfg(any(unix, windows))]
//! # {
//! let root = tempfile::tempdir()?;
//! let file = root.path().join("fee.rs");
//! let directory = root.path().join("private");
//! let broken = "pub fn fee(xs: &[u8]) -> u8 { xs[0] }";
//! fs::write(&file, broken)?;
//! let mut tester = Tester { cases: 10, ..Tester::default() };
//! # tester.verifier.reuse_dependencies = false;
//! let db = Database::open(&file, tester.edition, Some(&directory))?.unwrap();
//! let (first, saved) = db.run(&tester, broken, Some("fee"), true)?;
//! assert_eq!(first.exit_code(), 7);
//! assert_eq!(saved.saved, 1);
//! // A custom generator can inspect all prior failures before its own search.
//! let history = db.prime(&tester, broken, "fee", std::time::Instant::now())?;
//! assert_eq!(history.failures.len(), 1);
//! assert_eq!(history.summary.same_failure, 1);
//! history.validate()?;
//! let failure = &first.json()["targets"][0]["failure"];
//! assert!(!history.save(&history.failures[0].replay, failure)?);
//! let fixed = "pub fn fee(xs: &[u8]) -> u8 { xs.first().copied().unwrap_or(0) }";
//! fs::write(&file, fixed)?;
//! let (next, history) = db.run(&tester, fixed, Some("fee"), true)?;
//! assert_eq!(history.passed, 1);
//! assert_eq!(next.exit_code(), 6);
//! assert!(next.targets[0].methods[0].inputs >= 10);
//! # }
//! # Ok(())
//! # }
//! ```
//!
//! These examples are disposable. Keep reviewed, permanent regressions
//! separately with [super::file]. Only run trusted, deterministic code and
//! inputs. A checksum detects accidental damage. Anyone able to modify the
//! directory is trusted. A tape can disclose private argument values.
//!
//! A target retains its last 16 distinct examples in a file of at most
//! 400 KiB. Each token is limited to 24,000 bytes and 64 KiB of expanded
//! choice bytes. A run can select up to 128 stored inputs, with a 16 MiB
//! limit on each replay's event stream. All replays share the test deadline.
//! Writers merge under a lock and replace one record at a time. Readers
//! reject damaged records. Losing a record loses that history.
//!
//! Rejected preconditions, changed tape consumption and changed displayed
//! arguments are stale. A failure on a stale input still fails the test.
//! The original failure digest covers the kind, message and displayed result.
//! Inputs are compared by their tape and their reported names and values,
//! which cannot establish Rust type identity.

mod directory;
mod replay;
mod snapshot;
mod storage;

pub(in crate::testing) use file::{Confirmation, Observation, Witness};
pub(in crate::testing) use replay::History;
pub(in crate::testing) use snapshot::{Binding, Snapshot};

use super::{Edition, Error, digest, file, import, invalid, store};
use crate::{
    dependencies::sha256,
    testing::{Failure, TestReport, Tester, analyze, generic},
    workspace,
};
use directory::Directory;
use serde::Serialize;
use serde_json::Value;
use std::{
    fmt,
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};
use storage::Case;

/// A private database bound to a source file and edition. Opening one does
/// not create a file or directory. No path or function comes from a record.
#[derive(Clone)]
pub struct Database {
    file: PathBuf,
    path_id: String,
    edition: Edition,
    directory: Directory,
}

/// Aggregate counts. No paths, tapes, arguments or diagnostics are included.
#[derive(Debug, Default, PartialEq, Eq, Serialize)]
pub struct Summary {
    /// Stored inputs examined, including stale ones.
    pub replayed: usize,
    /// Matching inputs that now pass.
    pub passed: usize,
    /// Changed inputs and cases that cannot run exactly.
    pub stale: usize,
    /// Inputs with the same failure as the original.
    pub same_failure: usize,
    /// Matching inputs with a different failure.
    pub different_failure: usize,
    /// Failures that did not repeat in another process.
    pub unreproduced: usize,
    /// New examples written.
    pub saved: usize,
    /// Failures skipped because of limits, insufficient evidence or I/O.
    pub not_saved: usize,
}

impl Summary {
    /// True when there was no replay or storage activity to report.
    pub fn is_empty(&self) -> bool {
        self == &Self::default()
    }

    /// Machine-readable counts with the same names as the Rust fields.
    pub fn json(&self) -> Value {
        serde_json::to_value(self).expect("integer counts")
    }
}

impl fmt::Display for Summary {
    fn fmt(&self, out: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            out,
            "examples replayed={} passed={} stale={} same_failure={} different_failure={} unreproduced={} saved={} not_saved={}",
            self.replayed,
            self.passed,
            self.stale,
            self.same_failure,
            self.different_failure,
            self.unreproduced,
            self.saved,
            self.not_saved,
        )
    }
}

/// A named target's history before a custom generator runs. Even if all
/// stored inputs pass, the result remains incomplete until new inputs run.
#[must_use]
pub struct Prime {
    /// The first confirmed failure, if any, and any diagnostic in `error`.
    pub report: TestReport,
    /// Every current failure in replay order, newest input first. Check
    /// `reproduced` before using one as a confirmed counterexample.
    pub failures: Vec<Failure>,
    /// Outcomes of the historical inputs only.
    pub summary: Summary,
    snapshot: Rc<Snapshot>,
}

impl Prime {
    /// Save a new, independently confirmed failure for this target, with the
    /// same evidence requirements as [Database::save]. The target must be an
    /// eligible direct sample and the source must still match. Several calls
    /// can share the same deadline. Call [Self::validate] before the first
    /// save if a custom search intends to report a success.
    pub fn save(&self, token: &str, failure: &Value) -> Result<bool, Error> {
        self.snapshot.save(&self.report, token, failure)
    }

    /// Call before accepting a custom success, before saving new examples.
    /// A concurrent change or expired budget requires a new run.
    pub fn validate(&self) -> Result<(), Error> {
        self.snapshot.validate()
    }
}

impl Snapshot {
    pub(in crate::testing) fn save(
        &self,
        report: &TestReport,
        token: &str,
        failure: &Value,
    ) -> Result<bool, Error> {
        let Some((database, entry)) = self.single_target() else {
            return Err(invalid("private examples need one safe direct sample"));
        };
        if report.error.is_some() || !self.current_source() {
            return Err(Error::Evidence(
                "cannot save an example from an incomplete or changed run".into(),
            ));
        }
        database.insert(
            &entry.name,
            Case::confirmed(&entry.name, token, failure)?,
            self.remaining()?,
        )
    }
}

impl Database {
    /// Open an explicit, dedicated absolute directory outside a checkout.
    /// Its Unix mode must exclude group and other users. Missing directories
    /// are created privately on the first save. On Windows the caller must
    /// provide private inherited ACLs. No symlink or reparse point is allowed.
    ///
    /// With `None`, select `verificable/examples/v1` in the user's XDG cache
    /// (or `$HOME/.cache`). Return `Ok(None)` when Unix ownership and trusted
    /// ancestors cannot be established. Applications choose whether to opt in
    /// on CI. The database itself never publishes examples.
    pub fn open(
        file: &Path,
        edition: Edition,
        directory: Option<&Path>,
    ) -> Result<Option<Self>, Error> {
        let file = workspace::canonical(file)?;
        if !file.is_file() {
            return Err(invalid("private examples need a regular Rust source file"));
        }
        let directory = match Directory::open(&file, directory) {
            Err(_) if directory.is_none() => return Ok(None),
            result => result?,
        };
        Ok(Some(Self {
            path_id: sha256(file.as_os_str().as_encoded_bytes()),
            file,
            edition,
            directory,
        }))
    }

    /// A validated identifier for a named target's current contents. An
    /// absent record returns `None`. Corruption is an error, never an empty
    /// or successful replay.
    pub fn content_id(&self, name: &str) -> Result<Option<String>, Error> {
        self.directory.check(false)?;
        Ok(self.load(&self.key(name))?.0)
    }

    /// Store a trusted direct PBT failure JSON object, such as
    /// `report.json()["targets"][0]["failure"]`. Pass the exact reported
    /// name and independently confirmed replay token. No code runs in this
    /// method. The caller must supply real replay evidence for that target.
    /// A mismatched token, incomplete record or unconfirmed failure is
    /// rejected. Returns false for an existing case, keeping its baseline.
    pub fn save(&self, name: &str, token: &str, failure: &Value) -> Result<bool, Error> {
        self.insert(name, Case::confirmed(name, token, failure)?, Duration::MAX)
    }

    /// Replay prior examples for one explicit sample without generating
    /// inputs or reading success records. Pass the start of the enclosing
    /// command so the replay spends only its remaining time. Inspect
    /// [Prime::report], preserve [Prime::failures] and run the custom search
    /// with the remaining budget. Check [Prime::validate] before accepting
    /// success. Nothing is saved by this operation.
    pub fn prime(
        &self,
        tester: &Tester,
        source: &str,
        name: &str,
        start: Instant,
    ) -> Result<Prime, Error> {
        self.check(tester, Some(name), true)?;
        let selection = generic::Selection::new(Some(name))?;
        let file = analyze::selected(source, &selection)?;
        let (mut report, selected) = tester.prepare(&file, selection.name(), true)?;
        let snapshot = Snapshot::load(
            self,
            source,
            &report,
            &selected,
            start,
            tester.verifier.timeout,
        )?;
        let mut summary = Summary::default();
        let failures = if snapshot.has_cases() {
            replay::Run {
                tester,
                source,
                file: &file,
                selected: &selected,
                function: selection.name(),
                sample: true,
                start,
                snapshot: &snapshot,
            }
            .execute(&mut report, &mut summary, true)
        } else {
            Vec::new()
        };
        Ok(Prime {
            report,
            failures,
            summary,
            snapshot,
        })
    }

    // A built-in search already has the selected target and compiles its
    // own observer. Reuse both to replay the same program before discovery.
    pub(in crate::testing) fn prepare_search(
        &self,
        tester: &Tester,
        source: &str,
        report: &TestReport,
        selected: &[&analyze::Function],
        start: Instant,
    ) -> Result<Rc<Snapshot>, Error> {
        self.check(tester, Some(&report.targets[0].name), true)?;
        Snapshot::load(
            self,
            source,
            report,
            selected,
            start,
            tester.verifier.timeout,
        )
    }

    fn check(&self, tester: &Tester, function: Option<&str>, sample: bool) -> Result<(), Error> {
        if tester.edition != self.edition {
            return Err(invalid("Rust edition does not match the examples database"));
        }
        if tester.replay.is_some() || tester.verifier.keep.is_some() || tester.coverage {
            return Err(invalid(
                "private examples exclude replay, retained workspaces and coverage",
            ));
        }
        if sample && (function.is_none() || tester.prove) {
            return Err(invalid(
                "explicit sampling needs one function and excludes proof",
            ));
        }
        tester.validate(function)
    }

    /// Run [Tester::sample] when `sample` is true or [Tester::test] otherwise,
    /// on the current contents of this file. Only safe, direct, unambiguous
    /// PBT targets participate. Excludes explicit replay, retained workspaces
    /// and coverage. A cache hit cannot skip replay. Failure to write an
    /// example increments [Summary::not_saved] and preserves the finding.
    pub fn run(
        &self,
        tester: &Tester,
        source: &str,
        function: Option<&str>,
        sample: bool,
    ) -> Result<(TestReport, Summary), Error> {
        let start = Instant::now();
        self.check(tester, function, sample)?;
        let selection = generic::Selection::new(function)?;
        let function = selection.name();
        let file = analyze::selected(source, &selection)?;
        let (mut report, selected) = tester.prepare(&file, function, sample)?;
        let mut summary = Summary::default();
        let snapshot = match Snapshot::load(
            self,
            source,
            &report,
            &selected,
            start,
            tester.verifier.timeout,
        ) {
            Ok(snapshot) => snapshot,
            Err(error) => {
                report.error = Some(error);
                return Ok((report, summary));
            }
        };
        let mut report = crate::incremental::automatic(tester.verifier.reuse_dependencies, || {
            snapshot.scoped(|| {
                if snapshot.is_empty() {
                    return tester.run_prepared(
                        source,
                        &file,
                        function,
                        start,
                        sample,
                        (report, selected),
                    );
                }
                replay::Run {
                    tester,
                    source,
                    file: &file,
                    selected: &selected,
                    function,
                    sample,
                    start,
                    snapshot: &snapshot,
                }
                .execute(&mut report, &mut summary, false);
                report
            })
        });
        if report.error.is_none() {
            if snapshot.is_empty() {
                return Ok((report, summary));
            }
            if report.exit_code() == 7 {
                self.save_report(&report, &snapshot, &mut summary);
            } else if let Err(error) = snapshot.validate() {
                report.file_verified = false;
                report.error = Some(error);
            }
        }
        Ok((report, summary))
    }

    fn save_report(&self, report: &TestReport, snapshot: &Snapshot, summary: &mut Summary) {
        let json = report.json();
        for (i, target) in report.targets.iter().enumerate() {
            let Some(entry) = snapshot.get(&target.name) else {
                continue;
            };
            if entry.failed.get() {
                continue;
            }
            let Some(failure) = &target.failure else {
                continue;
            };
            if !snapshot.current_source() {
                summary.not_saved += 1;
                continue;
            }
            if !failure.reproduced {
                summary.unreproduced += 1;
            }
            let case = Case::confirmed(
                &target.name,
                &failure.replay,
                &json["targets"][i]["failure"],
            );
            match case.and_then(|case| self.insert(&target.name, case, snapshot.remaining()?)) {
                Ok(saved) => summary.saved += usize::from(saved),
                Err(_) => summary.not_saved += 1,
            }
        }
    }
}
