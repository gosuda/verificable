//! Verify standalone Rust functions annotated with `hax_lib` contracts.
//!
//! [The README](https://github.com/gosuda/verificable#readme) lists the supported
//! subset, toolchain prerequisites and trust boundary. Use trusted inputs and tools.
//!
//! ```no_run
//! let source = r#"
//! #[hax_lib::requires(x < 255)]
//! #[hax_lib::ensures(|result| result > x)]
//! pub fn increment(x: u8) -> u8 { x + 1 }
//! "#;
//! let report = verificable::verify(source)?;
//! assert_eq!(report.theorems[0].name, "subject.increment.spec.proof");
//! # Ok::<_, verificable::Error>(())
//! ```
mod input;
mod process;
mod project;
mod proof;

use std::{
    fs, io,
    path::PathBuf,
    process::ExitStatus,
    time::{Duration, Instant},
};
use thiserror::Error;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Theorem {
    /// Fully qualified Lean declaration.
    pub name: String,
    /// Goals remaining immediately after hax_mvcgen.
    pub conditions: usize,
    /// Transitive dependencies reported by Lean.collectAxioms.
    pub axioms: Vec<String>,
}

/// Evidence for an entire file. There is no partial success.
#[derive(Debug, Clone)]
pub struct Report {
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
    /// Defaults to true. The subject, proofs, audit and replay always run afresh.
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

/// Verify every function in the supplied Rust source using the default controls.
pub fn verify(source: &str) -> Result<Report, Error> {
    Verifier::default().verify(source)
}

impl Verifier {
    /// Check a fresh extraction using the pinned Lean toolchain and tactic modules.
    pub fn verify(&self, source: &str) -> Result<Report, Error> {
        let start = Instant::now();
        let targets = input::parse(source)?;
        let scratch;
        let dir = if let Some(path) = &self.keep {
            let mut builder = fs::DirBuilder::new();
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(path)?;
            path.canonicalize()?
        } else {
            scratch = tempfile::Builder::new().prefix("verificable-").tempdir()?;
            scratch.path().canonicalize()?
        };
        let runner = process::Runner {
            dir: &dir,
            start,
            timeout: self.timeout,
            verbose: self.verbose,
        };
        project::verify(&runner, source, &targets, self.reuse_dependencies)
    }
}
