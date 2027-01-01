//! Explore a small subset of ordinary scoped-thread Rust without editing the
//! input. Compile trusted code only. As with other tests this is no sandbox.
//!
//! Supply a worker and a scenario containing one `AtomicU64` or `Mutex<u64>`
//! constructor and one `thread::scope`. Each of 1–32 spawns calls the same
//! worker with that reference and a literal `u64`. Optional joins come last.
//! Direct `SeqCst` loads, stores and strong CAS attempts or a single critical
//! section are choice points. Retry loops start with a load or match a
//! strong CAS after an optional early return. Aliases, macros, other calls
//! and side effects outside the model are refused.
//!
//! All calls start ready. This tests their modeled interleavings only.
//! OS scheduling, weak memory, fairness and liveness are outside its scope.
//! A completed path can still violate a business rule. Check the final
//! value and the returns in spawn order, as in this double refund.
//! [Program::explore_batch] varies the initial value and per-call amounts on
//! the same compiled worker. A raw trace binds choices and runnable sets only.
//! Save the input and observations too when checking for changed behavior.
//!
//! ```
//! use verificable::testing::threads;
//! let mut program = threads::compile(r"
//! use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
//! fn refund(balance: &AtomicU64, amount: u64) -> bool {
//!     let read = balance.load(SeqCst);
//!     if read < amount { return false; }
//!     balance.store(read - amount, SeqCst);
//!     true
//! }
//! fn main() {
//!     let seller = AtomicU64::new(10_000);
//!     std::thread::scope(|s| {
//!         s.spawn(|| refund(&seller, 7_000));
//!         s.spawn(|| refund(&seller, 7_000));
//!     });
//! }")?;
//! let report = program.explore()?;
//! assert!(report.exhaustive);
//! let bad = report.examples.iter().find(|e| e.returns == [Some(true); 2]).unwrap();
//! assert_eq!((bad.count, bad.value), (4, 3_000));
//! let again = program.replay(&bad.run.trace)?;
//! assert_eq!(again.returns, bad.returns);
//!
//! let plan = threads::Plan {
//!     input: threads::Input { initial: 27, amounts: vec![5, 9] },
//!     seed: 6,
//!     limits: Default::default(),
//! };
//! let batch = program.explore_batch(&[plan])?;
//! assert!(batch[0].exhaustive());
//! assert_eq!(batch[0].executions[0].states.last().unwrap().value, 13);
//! # Ok::<_, verificable::Error>(())
//! ```
mod batch;
mod transform;
mod wire;

#[cfg(test)]
pub(super) mod tests;

use super::{
    harness,
    schedule::{self, Decision, Run, Seed},
};
use crate::{Error, Workspace, process::Runner};
pub use batch::{Execution, Exploration, Input, Plan, Snapshot};
use std::{
    fs,
    ops::Range,
    time::{Duration, Instant},
};
pub use wire::Step;
pub(super) use wire::{decode as decode_trace, encode as encode_trace};

/// A suspension point before one shared operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Load,
    Store,
    CompareExchange,
    Lock,
}

/// Byte range of the operation in the unmodified input.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Site {
    pub operation: Operation,
    pub range: Range<usize>,
}

/// One trace for each distinct outcome, final value and vector of returns.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Example {
    pub count: usize,
    pub value: u64,
    /// A call without a return value had not finished when the run stopped.
    pub returns: Vec<Option<bool>>,
    /// Failed means a worker panicked. Check business invariants separately.
    pub run: Run<Step, ()>,
}

/// A bounded search. An interrupted last example is excluded from paths.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Report {
    pub seed: u64,
    pub paths: usize,
    pub samples: usize,
    pub exhaustive: bool,
    pub examples: Vec<Example>,
}

/// Compiled once in a temporary directory. Each execution starts fresh.
#[derive(Debug)]
pub struct Program {
    pub sites: Vec<Site>,
    original: Input,
    workspace: Workspace,
}

fn invalid() -> Error {
    Error::Evidence("invalid thread simulation report".into())
}

fn example(line: &str) -> Result<Example, Error> {
    let (count, code, value, returns, seed, token): (
        usize,
        usize,
        u64,
        Vec<Option<bool>>,
        Option<u64>,
        String,
    ) = serde_json::from_str(line).map_err(|_| invalid())?;
    let outcome = wire::OUTCOMES.get(code).ok_or_else(invalid)?.clone();
    let trace = wire::decode(&token).ok_or_else(invalid)?;
    Ok(Example {
        count,
        value,
        returns,
        run: Run {
            seed,
            trace,
            outcome,
        },
    })
}

/// Check the original with rustc before building the instrumented copy.
/// The original program is never run.
pub fn compile(source: &str) -> Result<Program, Error> {
    compile_edition(source, super::Edition::default())
}

pub(super) fn compile_edition(source: &str, edition: super::Edition) -> Result<Program, Error> {
    let edition = format!("--edition={edition}");
    let converted = transform::convert(source)?;
    let program = Program {
        sites: converted.sites,
        original: converted.input,
        workspace: Workspace::create(None)?,
    };
    let runner = program.runner();
    let dir = runner.dir;
    fs::write(dir.join("original.rs"), source)?;
    let kind = if converted.main { "bin" } else { "lib" };
    runner.run(
        dir,
        "thread-source",
        "rustc",
        &[
            &edition,
            "-Funsafe-code",
            "--crate-type",
            kind,
            "original.rs",
        ],
    )?;
    fs::create_dir(dir.join("run"))?;
    fs::create_dir(dir.join("harness"))?;
    fs::create_dir(dir.join("schedule"))?;
    for (path, text) in [
        ("harness/choices.rs", include_str!("harness/choices.rs")),
        ("schedule.rs", include_str!("schedule.rs")),
        // The standalone worker only needs the std-only scheduler. Its
        // library-side Lean adapter depends on Cargo and is never called.
        ("schedule/lean.rs", ""),
        ("schedule/reduction.rs", ""),
        ("wire.rs", include_str!("threads/wire.rs")),
        ("runtime.rs", include_str!("threads/runtime.rs")),
        ("subject.rs", &converted.source),
    ] {
        fs::write(dir.join(path), text)?;
    }
    runner.run(
        dir,
        "thread-build",
        "rustc",
        &[
            &edition,
            "-Funsafe-code",
            "-Coverflow-checks=yes",
            // On macOS a wrapped cc can link a binary which aborts before
            // catch_unwind sees a panic. Use the system linker driver.
            #[cfg(target_os = "macos")]
            "-Clinker=/usr/bin/cc",
            "runtime.rs",
        ],
    )?;
    Ok(program)
}

impl Program {
    fn runner(&self) -> Runner<'_> {
        Runner {
            dir: self.workspace.dir(),
            start: Instant::now(),
            timeout: Duration::from_secs(60),
            verbose: false,
            #[cfg(unix)]
            scratch: None,
        }
    }

    fn execute(&mut self, args: &[&str]) -> Result<String, Error> {
        let runner = self.runner();
        let program = runner
            .dir
            .join(format!("runtime{}", std::env::consts::EXE_SUFFIX));
        runner.run_subject("threads", &program, args)?;
        Ok(fs::read_to_string(runner.dir.join("threads.log"))?)
    }

    /// Use the budgets of [`schedule::explore`] with seed zero.
    pub fn explore(&mut self) -> Result<Report, Error> {
        self.explore_seeded(Seed::default())
    }

    /// As [`Self::explore`], choosing the seed for the sampling phase.
    pub fn explore_seeded(&mut self, seed: impl Into<Seed>) -> Result<Report, Error> {
        let seed = seed.into().resolve();
        let output = self.execute(&["explore", &seed.to_string()])?;
        let mut lines = output.lines();
        let (paths, samples, exhaustive) =
            serde_json::from_str(lines.next().ok_or_else(invalid)?).map_err(|_| invalid())?;
        let examples = lines.map(example).collect::<Result<Vec<_>, _>>()?;
        if examples.is_empty() {
            return Err(invalid());
        }
        Ok(Report {
            seed,
            paths,
            samples,
            exhaustive,
            examples,
        })
    }

    /// Run up to 256 steps, keeping the chosen numeric seed.
    pub fn run(&mut self, seed: impl Into<Seed>) -> Result<Example, Error> {
        let seed = seed.into().resolve();
        example(&self.execute(&[&seed.to_string()])?)
    }

    /// Execute a raw trace without drawing a seed. Only runnable sets and
    /// choices are checked. Input or state changes can leave both unchanged.
    pub fn replay(&mut self, trace: &[Decision<Step>]) -> Result<Example, Error> {
        fs::write(self.workspace.dir().join("run/trace"), wire::encode(trace))?;
        example(&self.execute(&["replay"])?)
    }
}
