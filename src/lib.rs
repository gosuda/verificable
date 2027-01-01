//! Check panic freedom or explicit `hax_lib` contracts for Rust functions and methods.
//!
//! Use [`scan`] without proof tools, then [`verify_selected`] or [`verify_pinned`]
//! for source selections. [`verify`] and [`verify_contracts`] keep their strict
//! whole-file semantics. Proofs default to Rust 2024. For Rust 2021, use
//! the edition-specific methods on [`Verifier`], such as [`Verifier::verify_in_edition`].
//! Windows users run proofs inside Linux using WSL.
//! Every successful proof run also checks the extracted functions and
//! predicates against a separate interpretation of the selected Rust
//! syntax, checks how hax assembled each spec and replays all three modules.
//!
//! Use [`testing::Tester`] for property-based tests. Generate inputs with
//! [`testing::cases`] or [`requires!`] and explore deterministic schedules
//! with [`testing::schedule`], [`testing::threads`] and [`testing::network`].
//! Register scenarios with [`dst_test!`] for Cargo and the project checker.
//! A passing simulation covers the inputs and schedules explored in the
//! model. Report its results separately from Lean proofs.
//!
//! [The README](https://github.com/gosuda/verificable#readme) lists the supported
//! subset, toolchain prerequisites and trust boundary. Use trusted inputs and tools.
//!
//! ```no_run
//! let source = r#"
//! #[hax_lib::requires(x < 255)]
//! #[hax_lib::ensures(|result| result > x && result == x + 1)]
//! pub fn increment(x: u8) -> u8 { x + 1 }
//! "#;
//! let report = verificable::verify(source)?;
//! assert_eq!(report.theorems[0].name, "subject.increment.spec.proof");
//! # Ok::<_, verificable::Error>(())
//! ```
mod boolean_contracts;
mod correspondence;
mod dependencies;
mod environment;
mod guard;
pub mod incremental;
mod input;
pub mod inspect;
mod loops;
mod methods;
mod preconditions;
mod process;
mod project;
mod proof;
mod registration;
mod selection;
mod settings;
pub mod testing;
mod tools;
mod workspace;

// The CLI runs its own checks of the installed tools in the same kind of place.
#[doc(hidden)]
pub use workspace::Workspace;

pub use preconditions::Status as Precondition;
pub use selection::{
    CallContract, CallGraph, CallSite, Excluded, Scan, Scope, Selected, SelectionReport, plan,
    scan, scan_with_calls, verify_pinned, verify_pinned_scope, verify_selected,
};

use std::{
    fs, io,
    path::PathBuf,
    process::ExitStatus,
    time::{Duration, Instant},
};
use testing::Edition;
use thiserror::Error;

// The CLI parses previous registrations as Rust when reviewing updates.
// Use the same input limits as the library before invoking the parser.
#[doc(hidden)]
pub fn check_source_limits(source: &str) -> Result<(), Error> {
    guard::source(source)
}

/// A failed check. No error establishes that the contract is false.
#[derive(Debug, Error)]
#[non_exhaustive]
pub enum Error {
    /// The Rust parser rejected the source.
    #[error("invalid Rust or contract syntax: {0}")]
    Syntax(#[from] syn::Error),
    /// The file is outside the supported language.
    #[error("unsupported input: {0}")]
    Input(String),
    /// A file or process operation failed.
    #[error("verification I/O error: {0}")]
    Io(#[from] io::Error),
    /// A prerequisite was unavailable.
    #[error("cannot start {stage}: {source}")]
    Launch {
        /// Stage name, also the log stem in a retained workspace.
        stage: &'static str,
        /// OS error when launching the tool.
        source: io::Error,
    },
    /// The entire failing Lean stream contained only exhausted-ladder errors.
    #[error("Vermilion left a goal open\n{diagnostic}")]
    OpenGoals {
        /// Human-readable proof transcript.
        diagnostic: String,
    },
    /// A tool exited unsuccessfully or proof diagnostics were ambiguous.
    #[error("{stage} failed ({status})\n{diagnostic}")]
    Tool {
        /// Stage name.
        stage: &'static str,
        /// Child process status.
        status: ExitStatus,
        /// Tail of the tool's output.
        diagnostic: String,
    },
    /// The verifier could not establish the expected proof provenance.
    #[error("verification refused: {0}")]
    Evidence(String),
    /// The wall-clock budget was exhausted.
    #[error("verification timed out during {0}")]
    Timeout(&'static str),
}

/// A theorem accepted by Lean, audited and replayed by leanchecker.
/// Verification also requires unconditional equalities for the body and
/// contracts, and a proof of the meaning of the extracted spec.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theorem {
    /// Fully qualified Lean declaration.
    pub name: String,
    /// Goals remaining after hax_mvcgen, including any additional proof
    /// that all reached calls satisfy their callees' preconditions.
    pub conditions: usize,
    /// Union of the contract and call precondition proof dependencies reported by
    /// Lean.collectAxioms. Correspondence proofs are audited separately
    /// against the same allowlist.
    pub axioms: Vec<String>,
}

impl Theorem {
    /// Whether Vermilion discharged residual goals. A false value means that
    /// hax_mvcgen closed every goal, with the same audit and replay.
    pub fn used_vrml(&self) -> bool {
        self.conditions > 0
    }
}

/// Property checked for every function in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    /// Check postconditions and panic freedom under the stated preconditions.
    Contracts,
    /// Check panic freedom for all inputs. No functional behavior is inferred.
    PanicFreedom,
}

impl std::fmt::Display for Mode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Contracts => "contracts",
            Self::PanicFreedom => "panic-freedom",
        })
    }
}

/// Parse the file and select its verification mode without running any proof tools.
pub fn verification_mode(source: &str) -> Result<Mode, Error> {
    let input = input::parse(source)?;
    input.check_assumptions()?;
    Ok(input.mode)
}

/// Evidence for every requested target. See [`SelectionReport::scan`] for coverage.
#[derive(Debug, Clone)]
pub struct Report {
    /// Distinguishes explicit contracts from automatic panic-freedom checks.
    pub mode: Mode,
    /// One entry for every input function.
    pub theorems: Vec<Theorem>,
    /// Successful Vermilion ladder rungs in trace order.
    pub rungs: Vec<String>,
}

/// Run controls. No Lean or Cargo project files are required from the caller.
#[derive(Debug, Clone)]
pub struct Verifier {
    /// Total time budget including downloads and building dependencies. Default 45 minutes.
    pub timeout: Duration,
    /// Create a new directory after input validation and retain it on success or failure.
    /// Its parent must exist and the directory itself must not already exist.
    pub keep: Option<PathBuf>,
    /// Print the stage and command to standard error.
    pub verbose: bool,
    /// Share pinned Lake packages and Vermilion build outputs between runs.
    /// Defaults to true. Setting this to false also disables result reuse.
    pub reuse_dependencies: bool,
}

impl Default for Verifier {
    fn default() -> Self {
        Self {
            timeout: Duration::from_secs(45 * 60),
            keep: None,
            verbose: false,
            reuse_dependencies: true,
        }
    }
}

/// Verify all explicit contracts or, in a wholly unannotated file, panic freedom.
/// Mixed and incomplete contracts are rejected. Use [`verify_contracts`] when
/// removing all contracts must be an error.
pub fn verify(source: &str) -> Result<Report, Error> {
    Verifier::default().verify(source)
}

/// Require explicit postconditions for every function and check them.
pub fn verify_contracts(source: &str) -> Result<Report, Error> {
    Verifier::default().verify_contracts(source)
}

impl Verifier {
    /// Check Rust 2024 with the pinned Lean tools or reuse matching audited evidence.
    pub fn verify(&self, source: &str) -> Result<Report, Error> {
        self.verify_in_edition(source, Edition::default())
    }

    /// Like [`Self::verify`], using Rust 2021 or 2024 for extraction.
    /// Rust 2018 is supported only for tests.
    pub fn verify_in_edition(&self, source: &str, edition: Edition) -> Result<Report, Error> {
        self.check(source, false, edition)
    }

    /// Run with these controls and reject a file lacking explicit contracts.
    pub fn verify_contracts(&self, source: &str) -> Result<Report, Error> {
        self.verify_contracts_in_edition(source, Edition::default())
    }

    /// Like [`Self::verify_contracts`], using Rust 2021 or 2024 for extraction.
    pub fn verify_contracts_in_edition(
        &self,
        source: &str,
        edition: Edition,
    ) -> Result<Report, Error> {
        self.check(source, true, edition)
    }

    fn check(
        &self,
        source: &str,
        require_contracts: bool,
        edition: Edition,
    ) -> Result<Report, Error> {
        crate::inspect::verification(|| {
            let start = Instant::now();
            let input = input::parse(source)?;
            input.check_assumptions()?;
            input.check_loop_names()?;
            if require_contracts && input.mode != Mode::Contracts {
                return Err(Error::Input(
                    "explicit hax_lib::ensures contracts required".into(),
                ));
            }
            incremental::automatic(self.keep.is_none() && self.reuse_dependencies, || {
                self.run(start, source, &input, None, edition)
            })
        })
    }

    fn run(
        &self,
        start: Instant,
        original: &str,
        input: &input::Input<'_>,
        scope: Option<&CallGraph>,
        edition: Edition,
    ) -> Result<Report, Error> {
        let manifest = project::SubjectManifest::new(edition)?;
        let mut entry = if inspect::requested() {
            // Keep the dependency cache and accounting, but never read or
            // write an incremental proof result for a declaration query.
            incremental::Entry::new(incremental::Method::Lean, "inspect", None)
        } else {
            incremental::lean::entry(self, original, input, scope, edition)
        };
        if let Some(report) = entry.lookup(|value| incremental::lean::decode(value, input)) {
            incremental::theorems(report.theorems.len(), true);
            return Ok(report);
        }
        let report = self.workspace(start, |runner| {
            if let Some(scan) = scope {
                fs::write(runner.dir.join("selection.json"), scan.json().to_string())?;
            }
            project::verify(
                runner,
                original,
                input,
                self.reuse_dependencies,
                scope.map(|graph| &graph.scan),
                &manifest,
            )
        })?;
        if incremental::active() {
            incremental::theorems(report.theorems.len(), false);
            entry.store(&incremental::lean::encode(&report));
        }
        Ok(report)
    }

    /// Proofs and tests share the private directory, its cleanup after an
    /// interruption, the time budget and --keep.
    fn workspace<T>(
        &self,
        start: Instant,
        work: impl FnOnce(&process::Runner<'_>) -> Result<T, Error>,
    ) -> Result<T, Error> {
        let workspace = Workspace::create(self.keep.as_deref())?;
        let dir = workspace.dir();
        if self.verbose {
            eprintln!("[workspace] {}", dir.display());
        }
        let runner = process::Runner {
            dir,
            start,
            timeout: self.timeout,
            verbose: self.verbose,
            #[cfg(unix)]
            scratch: if self.keep.is_none() && start.elapsed() < self.timeout {
                Some(process::ScratchGuard::start(dir)?)
            } else {
                None
            },
        };
        work(&runner)
    }
}

#[cfg(test)]
mod edition_tests {
    use super::*;

    const SOURCE: &str = "#[hax_lib::ensures(|r| r == x)] pub fn identity(x: u8) -> u8 { x }";
    const PLAN: &[(&str, Mode)] = &[("identity", Mode::Contracts)];

    // Stop at the first tool. The retained crate must already have the
    // requested edition and exactly the original lock and dependencies.
    fn check<T>(edition: Edition, verify: impl FnOnce(&Verifier) -> Result<T, Error>) {
        let workspace = Workspace::create(None).unwrap();
        let keep = workspace.dir().join("subject");
        let verifier = Verifier {
            keep: Some(keep.clone()),
            timeout: Duration::ZERO,
            ..Verifier::default()
        };
        let error = verify(&verifier).err().expect("no proof should run");
        if edition == Edition::Rust2018 {
            assert!(
                matches!(error, Error::Input(ref why) if why.contains("2018")),
                "{error}"
            );
            assert!(!keep.exists());
            return;
        }
        assert!(matches!(error, Error::Timeout("hax")), "{error}");
        let template = include_str!("../lean/input.toml");
        let expected = match edition {
            Edition::Rust2021 => template.replace("edition = \"2024\"", "edition = \"2021\""),
            _ => template.to_owned(),
        };
        assert_eq!(
            fs::read_to_string(keep.join("Cargo.toml")).unwrap(),
            expected
        );
        assert_eq!(
            fs::read(keep.join("Cargo.lock")).unwrap(),
            include_bytes!("../lean/input.lock")
        );
    }

    #[test]
    fn explicit_editions_reach_strict_selected_and_registered_extractions() {
        for &edition in Edition::ALL {
            check(edition, |v| v.verify_in_edition(SOURCE, edition));
            check(edition, |v| v.verify_contracts_in_edition(SOURCE, edition));
            check(edition, |v| {
                v.verify_selected_in_edition(SOURCE, Some("identity"), edition)
            });
            check(edition, |v| {
                v.verify_pinned_scope_in_edition(SOURCE, None, PLAN, Scope::File, &[], edition)
            });
        }
    }

    #[test]
    fn tester_passes_the_source_edition_to_proof_extraction() {
        for &edition in Edition::ALL {
            check(edition, |verifier| {
                let tester = testing::Tester {
                    edition,
                    prove: true,
                    verifier: verifier.clone(),
                    ..testing::Tester::default()
                };
                let report = tester.test(SOURCE, None)?;
                assert_eq!(report.edition, edition);
                assert!(!report.file_verified);
                report.error.map_or(Ok(()), Err)
            });
        }
    }

    #[test]
    fn legacy_methods_keep_the_original_rust_2024_manifest() {
        let edition = Edition::Rust2024;
        check(edition, |v| v.verify(SOURCE));
        check(edition, |v| v.verify_contracts(SOURCE));
        check(edition, |v| v.verify_selected(SOURCE, None));
        check(edition, |v| v.verify_pinned(SOURCE, None, PLAN));
        check(edition, |v| {
            v.verify_pinned_scope(SOURCE, None, PLAN, Scope::File, &[])
        });
    }
}
