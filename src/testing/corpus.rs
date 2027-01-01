//! Keep one test's failing cases as local regressions.
//!
//! Save only a counterexample you have reviewed. Reports, tokens and saved
//! files can contain private arguments, messages and application state.
//! Review them before committing or sharing anything. Checksums detect
//! accidental edits. Only run trusted code, projects and inputs.
//!
//! `cargo verificable corpus save --from failure.json --dir tests/fees
//! --file src/lib.rs --function fee` selects the named failure from
//! `cargo verificable test --json`. A standalone report has no file name,
//! so the caller supplies that binding. Use `--edition 2021` for Rust 2021.
//! For registered scenarios replace both file flags with
//! `--package shop --scenario payment`. Use one directory per target.
//! Replace `save --from failure.json` with `run` to check it again.
//! The CLI reads up to 16 MiB of JSON. A directory holds up to 1024
//! format-1 files of 64 KiB each. Keep unrelated files outside it.
//!
//! In an ordinary Cargo test, call [Target::check] before drawing fresh
//! inputs. It never removes passing cases or adds new ones.
//!
//! ```no_run
//! use verificable::testing::{corpus, Edition};
//!
//! #[test]
//! fn regressions() -> Result<(), verificable::Error> {
//!     corpus::file("src/lib.rs", "fee", Edition::Rust2024).check("tests/fees")?;
//!     corpus::scenario("shop", "payment").check("tests/payments")
//! }
//! ```
//!
//! File cases retry one safe PBT input, including concrete generics and
//! real Tokio. Miri, overlapping calls and cancellation are outside this
//! format. Registered `dst_test!` scenarios run through their actual Cargo
//! test target, built once with `--frozen`. Tokio retries the input only.
//! Models, threads and `sim` require all recorded decisions and observations.
//! The failing property may now succeed on that same path. In `sim` only
//! the root task's final completion event may be added. Changed observations
//! and incomplete executions cannot count as a pass.
//! File failures match by kind, message and reported return value.
//! Registered scenarios match by failure reason after replay checks.
//! A successful run covers only the saved cases and never proves the code.
//!
//! For private, automatically retried file inputs, see [examples]. That
//! database is independent of these reviewed regressions and their format.

pub mod examples;
mod file;
mod import;
mod registered;
mod store;

use super::{Edition, dst::digest};
use crate::{Error, Verifier};
use serde::{Deserialize, Serialize};
use std::{path::Path, time::Instant};

pub(super) use registered::{CONTROL, Expectation};

/// A caller-selected test. No command, path or new target is taken from
/// a failure report or corpus when executing code.
#[derive(Debug, Clone, Copy)]
pub struct Target<'a>(Selection<'a>);

#[derive(Debug, Clone, Copy)]
enum Selection<'a> {
    File {
        file: &'a str,
        function: &'a str,
        edition: Edition,
    },
    Scenario {
        package: &'a str,
        name: &'a str,
    },
}

/// Use a source file relative to the working directory and the exact
/// reported name, including any concrete generic arguments.
pub fn file<'a>(file: &'a str, function: &'a str, edition: Edition) -> Target<'a> {
    Target(Selection::File {
        file,
        function,
        edition,
    })
}

/// Select a direct `dst_test!` in `tests/verificable_dst.rs`. Run from
/// the package or workspace that owns it. Its edition is checked with Cargo.
pub fn scenario<'a>(package: &'a str, name: &'a str) -> Target<'a> {
    Target(Selection::Scenario { package, name })
}

/// Only [Passed](Self::Passed) satisfies a permanent regression test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[non_exhaustive]
pub enum Outcome {
    /// The original failure recurred.
    SameFailure,
    /// The same input or controlled path failed in a different way.
    DifferentFailure,
    /// This input or controlled path completed successfully.
    Passed,
    /// The current code could not replay this case exactly.
    Stale,
}

impl Outcome {
    /// The stable name printed by the CLI.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SameFailure => "same_failure",
            Self::DifferentFailure => "different_failure",
            Self::Passed => "passed",
            Self::Stale => "stale",
        }
    }
}

/// One saved case, identified without printing its private input.
#[derive(Debug, Serialize)]
pub struct CaseResult {
    /// Stable file stem in the corpus directory.
    pub id: String,
    /// Whether this specific case passed.
    pub outcome: Outcome,
}

/// Evidence for a single selected test, in stable case order.
#[derive(Debug, Serialize)]
#[must_use]
pub struct Report {
    /// The registered engine, or `pbt` or `tokio` for a file.
    pub engine: String,
    /// True only for controlled simulations.
    pub schedule_controlled: bool,
    /// One result for every saved case.
    pub cases: Vec<CaseResult>,
}

impl Report {
    /// 7 for a counterexample, 8 for incomplete replay and 6 when all
    /// cases passed. A tested case cannot establish a proof.
    pub fn exit_code(&self) -> u8 {
        if self
            .cases
            .iter()
            .any(|r| matches!(r.outcome, Outcome::SameFailure | Outcome::DifferentFailure))
        {
            7
        } else if self.cases.is_empty() || self.cases.iter().any(|r| r.outcome == Outcome::Stale) {
            8
        } else {
            6
        }
    }
}

/// Saving the same input and choices again keeps the original evidence.
#[derive(Debug, Serialize)]
pub struct Saved {
    /// File stem derived from the test identity and concrete case.
    pub id: String,
    /// False for an existing regression.
    pub created: bool,
}

fn invalid(reason: &str) -> Error {
    Error::Input(reason.into())
}

fn evidence() -> Error {
    Error::Evidence("could not confirm the corpus replay result".into())
}

// Cargo features can change the ordering of serde_json object keys.
fn input_digest(input: &serde_json::Value) -> Option<String> {
    let arguments: std::collections::BTreeMap<_, _> = input
        .as_object()?
        .iter()
        .map(|(key, value)| Some((key, value.as_str()?)))
        .collect::<Option<_>>()?;
    Some(digest(&arguments))
}

impl Target<'_> {
    /// Explicitly save the selected counterexample from a local JSON report.
    /// No test code runs. A new case is written without replacing any file.
    pub fn save(&self, directory: impl AsRef<Path>, json: &str) -> Result<Saved, Error> {
        let case = import::select(self.0, json)?;
        store::save(directory.as_ref(), case)
    }

    /// Execute only the selected test's permanent cases. Empty, malformed
    /// or mismatched corpora are errors. Inspect every [Outcome].
    pub fn run(&self, directory: impl AsRef<Path>) -> Result<Report, Error> {
        let cases = store::load(directory.as_ref())?;
        let test = &cases
            .first()
            .ok_or_else(|| invalid("empty regression corpus"))?
            .1
            .test;
        if !test.matches(self.0) {
            return Err(invalid(
                "the corpus belongs to a different test or Rust edition",
            ));
        }
        let mut report = Report {
            engine: test.engine().into(),
            schedule_controlled: test.controlled(),
            cases: cases
                .iter()
                .map(|(id, _)| CaseResult {
                    id: id.clone(),
                    outcome: Outcome::Stale,
                })
                .collect(),
        };
        Verifier::default().workspace(Instant::now(), |runner| match self.0 {
            Selection::File {
                file,
                function,
                edition,
            } => file::run(runner, file, function, edition, &cases, &mut report),
            Selection::Scenario { package, name } => {
                registered::run(runner, package, name, &cases, &mut report)
            }
        })?;
        Ok(report)
    }

    /// Require every saved case to pass. Use `?` in a Cargo test.
    pub fn check(&self, directory: impl AsRef<Path>) -> Result<(), Error> {
        let report = self.run(directory)?;
        if let Some(row) = report.cases.iter().find(|r| r.outcome != Outcome::Passed) {
            return Err(Error::Evidence(format!(
                "regression {}: {}",
                row.id,
                row.outcome.as_str()
            )));
        }
        Ok(())
    }
}
