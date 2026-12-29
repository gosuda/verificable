//! Run a fresh [schedule model](super::schedule::Model) for each input and order.
//! [`Status::Passed`] covers all orders of the admitted **fixed** inputs.
//! [`Status::Sampled`] covers the generated inputs or sampled orders tried.
//! Neither proves a property for every input. Check the status even when
//! `first_failure` is absent. Empty, exhausted, interrupted and erroneous
//! executions do not pass.
//!
//! For [`Status::Interrupted`], check [`Report::interruption`]. Zero path or
//! step capacity leaves an input without a plan ([`Interruption::Budget`]).
//! An unfinished path can have runnable work left at the step limit
//! ([`Interruption::StepLimit`]) or all tasks waiting ([`Interruption::Blocked`]).
//! A completed prefix without the requested sampling coverage is
//! [`Interruption::PathLimit`]. A batch with no requested inputs is empty.
//!
//! # Fixed and generated inputs
//!
//! This reader expects a published value. Reading before publication
//! happens to work for zero. A generated nonzero value exposes the race.
//!
//! ```
//! use verificable::testing::{cases::{Cases, Failure, Status}, schedule::Model};
//!
//! struct Publication { value: u64, written: bool, read: Option<u64> }
//!
//! impl Model for Publication {
//!     type Id = u8;
//!     type Failure = String;
//!     fn runnable(&self) -> Option<Vec<u8>> {
//!         match (self.written, self.read.is_some()) {
//!             (false, false) => Some(vec![0, 1]),
//!             (false, true) => Some(vec![0]),
//!             (true, false) => Some(vec![1]),
//!             (true, true) => None,
//!         }
//!     }
//!     fn step(&mut self, id: u8) -> Result<(), String> {
//!         if id == 0 {
//!             self.written = true;
//!         } else {
//!             self.read = Some(if self.written { self.value } else { 0 });
//!             if self.read != Some(self.value) {
//!                 return Err("stale read".into());
//!             }
//!         }
//!         Ok(())
//!     }
//! }
//!
//! let start = |&value: &u64| Publication { value, written: false, read: None };
//! let observe = |m: &Publication| (m.value, m.written, m.read);
//! let fixed = Cases::fixed([0]).check("publish-v1", start, observe);
//! assert_eq!((fixed.status, fixed.paths), (Status::Passed, 2));
//! let report = Cases::any::<u64>().seed(42).check("publish-v1", start, observe);
//! assert_eq!(report.status, Status::Failed);
//! let original = report.first_failure.unwrap();
//! assert_eq!(original.input(), &u64::MAX);
//! let smaller = report.shrunk.unwrap();
//! assert_eq!(smaller.input(), &1);
//!
//! // Save the original. The reduced example can be saved separately.
//! let path = std::path::PathBuf::from("publication.case");
//! # let directory = tempfile::tempdir()?;
//! # let path = directory.path().join(path);
//! std::fs::write(&path, original.encode()?)?;
//! type Saved = Failure<u64, u8, String, (u64, bool, Option<u64>)>;
//! let loaded = Saved::decode(&std::fs::read_to_string(&path)?)?;
//! let end = loaded.replay_for("publish-v1", &u64::MAX, start, observe)?;
//! assert_eq!(end.read, Some(0));
//! # Ok::<_, Box<dyn std::error::Error>>(())
//! ```
//!
//! # Share one batch across executors
//!
//! A custom generator can use earlier draws as inclusive bounds. For
//! independent values use `Cases::any::<(u64, u64)>()`. Only [`Cases::prepare`]
//! resolves a random seed. Log [`Batch::seed`] and use that number to
//! generate the same batch again.
//!
//! ```
//! use verificable::testing::{cases::{Cases, Config}, schedule::Seed};
//!
//! let batch = Cases::generate(|g| {
//!     let size = g.number(u64::MAX);
//!     (size, g.number(size))
//! }).requires(|&(size, _)| size > 0)
//!   .with(Config { cases: 8, seed: Seed::Random, ..Config::default() })
//!   .prepare();
//! assert!(!batch.exhausted);
//! assert_eq!(batch.inputs().len(), 8);
//! assert_eq!(batch.plans().len(), batch.inputs().len());
//! for plan in batch.plans() {
//!     let &(size, offset) = plan.input;
//!     assert!(offset <= size);
//!     // Give plan.input, plan.seed and plan.limits to each executor.
//! }
//! ```
//!
//! Use [`Batch::check`] with different models, [`Batch::run`] with a fallible
//! external runner, or iterate [`Batch::plans`] directly for each backend.
//! [`Execution::from_search`] converts the scheduler's search summary
//! after you count decisions in the visitor.
//! The same limits apply per sweep. Direct iteration leaves checking
//! coverage, precondition exhaustion and errors to the caller.
//!
//! A single fixed input uses [`Config::single`]. Other batches default to
//! 1024 attempts including rejects and duplicates, 64 systematic paths
//! and 16 samples per input, and 256 decisions per path. Generators aim
//! for 32 distinct inputs. The global limits are 2560 starts and 655360
//! decisions. Each of up to 100 shrink attempts uses the remaining
//! global path and step budgets. Shrinking simplifies recorded generator
//! choices and schedule indices. It preserves the failure kind but does
//! not guarantee a minimum. Fixed input values are never changed.
//!
//! Only run trusted generators, predicates, models and observers. Calls
//! must be deterministic and return. A step budget cannot interrupt one.

mod input;
mod model;
mod recording;
mod report;
#[cfg(test)]
mod tests;

pub use input::{Arbitrary, Generator};
pub use model::ModelFailure;
pub(super) use recording::Observed;
pub use recording::{Failure, ReplayError};
pub use report::{Execution, Interruption, Report, Shrink, Status};

use super::{
    harness::choices::Rng,
    schedule::{Limits, Seed},
};

/// Bounds for one batch. Defaults allow 32 distinct generated inputs and
/// at most 64 systematic paths plus 16 samples of 256 steps per input.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    /// Resolved once in [`Cases::prepare`]. The default is zero.
    pub seed: Seed,
    /// Distinct generated inputs requested after filtering. Fixed inputs
    /// keep their supplied order and multiplicity.
    pub cases: usize,
    /// Maximum input attempts, including duplicates and precondition rejects.
    pub attempts: usize,
    /// Per-input schedule budgets.
    pub limits: Limits,
    /// Maximum path starts in a sweep, including interruptions and shrinking.
    pub max_paths: usize,
    /// Maximum decisions in a sweep, including interruptions and shrinking.
    pub max_steps: usize,
    /// Additional generator or schedule simplifications to try on failure.
    pub shrink: usize,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            seed: Seed::Default,
            cases: 32,
            attempts: 1024,
            limits: Limits {
                paths: 64,
                samples: 16,
                steps: 256,
            },
            max_paths: 2560,
            max_steps: 655_360,
            shrink: 100,
        }
    }
}

impl Config {
    /// Default for a single fixed input. Retain the ordinary scheduler's
    /// 4096 systematic paths and 128 samples, each of up to 256 steps.
    pub fn single() -> Self {
        let limits = Limits::default();
        let max_paths = limits.paths + limits.samples;
        Self {
            limits,
            max_paths,
            max_steps: max_paths * limits.steps,
            ..Self::default()
        }
    }
}

type Draw<'a, C> = Box<dyn Fn(&mut Generator) -> C + 'a>;
type Requires<'a, C> = Box<dyn Fn(&C) -> bool + 'a>;

enum Inputs<'a, C> {
    Fixed(Vec<C>),
    Generated(Draw<'a, C>, Option<usize>),
}

/// Build a reusable batch with [`Cases::fixed`], [`Cases::any`] or
/// [`Cases::generate`]. Call [`Cases::prepare`] once to share inputs.
#[must_use]
pub struct Cases<'a, C> {
    inputs: Inputs<'a, C>,
    requires: Requires<'a, C>,
    config: Config,
}

impl<'a> Cases<'a, ()> {
    /// Generate common unsigned integers, booleans and tuples of up to
    /// four fields. Nested tuples work too.
    pub fn any<C: Arbitrary + 'a>() -> Cases<'a, C> {
        Cases {
            inputs: Inputs::Generated(Box::new(C::generate), C::SIZE),
            requires: Box::new(|_| true),
            config: Config::default(),
        }
    }
}

impl<'a, C> Cases<'a, C> {
    /// Use a finite list as supplied. A single input uses [`Config::single`].
    pub fn fixed(inputs: impl Into<Vec<C>>) -> Self {
        let inputs = inputs.into();
        let config = if inputs.len() == 1 {
            Config::single()
        } else {
            Config::default()
        };
        Self {
            inputs: Inputs::Fixed(inputs),
            requires: Box::new(|_| true),
            config,
        }
    }

    /// Draw the all-zero, maximum, one, maximum-minus-one and two mixed
    /// boundary cases first, then use the property tester's random draws.
    pub fn generate(draw: impl Fn(&mut Generator) -> C + 'a) -> Self {
        Self {
            inputs: Inputs::Generated(Box::new(draw), None),
            requires: Box::new(|_| true),
            config: Config::default(),
        }
    }

    /// Keep only inputs admitted by this contract. Apply it to shrink
    /// candidates too. Calling this again replaces the previous predicate.
    pub fn requires(mut self, predicate: impl Fn(&C) -> bool + 'a) -> Self {
        self.requires = Box::new(predicate);
        self
    }

    /// Replace all settings, including the single-input defaults.
    pub fn with(mut self, config: Config) -> Self {
        self.config = config;
        self
    }

    /// Set only the seed. Either a number or a [`Seed`] is accepted.
    pub fn seed(mut self, seed: impl Into<Seed>) -> Self {
        self.config.seed = seed.into();
        self
    }

    /// Generate and filter once. Repeated [`Batch::plans`] calls never
    /// regenerate inputs or resolve a fresh seed.
    pub fn prepare(self) -> Batch<'a, C>
    where
        C: Eq,
    {
        let Self {
            config,
            inputs,
            requires,
        } = self;
        let seed = config.seed.resolve();
        let mut batch = Batch {
            seed,
            attempts: 0,
            rejected: 0,
            duplicates: 0,
            exhausted: false,
            entries: Vec::new(),
            draw: None,
            requires,
            config,
        };
        match inputs {
            Inputs::Fixed(inputs) => {
                batch.exhausted = inputs.len() > config.attempts;
                for input in inputs.into_iter().take(config.attempts) {
                    batch.add(input, None);
                }
                batch.exhausted |= batch.rejected > 0 && batch.entries.is_empty();
            }
            Inputs::Generated(draw, size) => {
                let goal = config.cases.min(size.unwrap_or(usize::MAX));
                let mut rng = Rng::new(seed);
                while batch.entries.len() < goal && batch.attempts < config.attempts {
                    let mut g = Generator::new(batch.attempts, rng.next());
                    let input = draw(&mut g);
                    batch.add(input, Some(g.choices()));
                }
                batch.exhausted = batch.entries.len() < goal;
                batch.draw = Some(draw);
            }
        }
        batch
    }
}

struct Entry<C> {
    input: C,
    choices: Option<Vec<u64>>,
}

/// Concrete inputs with one numeric root seed, reusable across executors.
#[must_use]
pub struct Batch<'a, C> {
    pub seed: u64,
    pub attempts: usize,
    pub rejected: usize,
    pub duplicates: usize,
    /// The attempt budget was insufficient or every fixed input was rejected.
    pub exhausted: bool,
    entries: Vec<Entry<C>>,
    draw: Option<Draw<'a, C>>,
    requires: Requires<'a, C>,
    config: Config,
}

/// The exact arguments for one [`super::schedule::explore_bounded`] call
/// or for an external executor with equivalent limits.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Plan<'a, C> {
    pub input: &'a C,
    /// Root seed plus the zero-based index, wrapping at `u64::MAX`.
    pub seed: u64,
    pub limits: Limits,
}

impl<C> Batch<'_, C> {
    fn add(&mut self, input: C, choices: Option<Vec<u64>>)
    where
        C: Eq,
    {
        self.attempts += 1;
        if !(self.requires)(&input) {
            self.rejected += 1;
        } else if choices.is_some() && self.entries.iter().any(|e| e.input == input) {
            self.duplicates += 1;
        } else {
            self.entries.push(Entry { input, choices });
        }
    }

    /// All accepted inputs, including any with no budget left to run.
    pub fn inputs(&self) -> impl ExactSizeIterator<Item = &C> {
        self.entries.iter().map(|e| &e.input)
    }

    /// Reserve each input's share before running any model. The same plans
    /// apply even if another executor finishes its paths sooner. Each path
    /// reserves its full step limit. Systematic paths take priority over
    /// samples. A smaller number of plans than inputs signals interruption.
    pub fn plans(&self) -> impl ExactSizeIterator<Item = Plan<'_, C>> {
        let Config {
            limits,
            max_paths,
            max_steps,
            ..
        } = self.config;
        let mut n = self.entries.len().min(max_paths).min(max_steps);
        if limits.steps == 0 || (limits.paths == 0 && limits.samples == 0) {
            n = 0;
        }
        self.inputs()
            .take(n)
            .enumerate()
            .map(move |(index, input)| {
                let share = |total: usize| total / n + usize::from(index < total % n);
                let steps = limits.steps.min(share(max_steps));
                let capacity = share(max_paths).min(share(max_steps) / steps);
                let paths = limits.paths.min(capacity);
                let samples = limits.samples.min(capacity - paths);
                Plan {
                    input,
                    seed: self.seed.wrapping_add(index as u64),
                    limits: Limits {
                        paths,
                        samples,
                        steps,
                    },
                }
            })
    }
}

impl<'a, C: Eq> Cases<'a, C> {
    // Apply only explicit CLI overrides. A replay uses the saved concrete
    // value without drawing again, but still checks the current admission
    // rules and membership of a fixed set.
    pub(super) fn for_dst(
        mut self,
        seed: Option<u64>,
        count: Option<usize>,
        replay: Option<C>,
    ) -> Batch<'a, C> {
        if let Some(seed) = seed {
            self = self.seed(seed);
        }
        if let Some(count) = count {
            self.config.cases = count;
        }
        if let Some(value) = replay {
            let absent = matches!(&self.inputs, Inputs::Fixed(xs) if !xs.contains(&value));
            self.inputs = Inputs::Fixed(if absent { Vec::new() } else { vec![value] });
        }
        self.prepare()
    }
}
