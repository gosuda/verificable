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
//! let (fixed, sampling) = Cases::fixed([0]).check_with_sampling("publish-v1", start, observe);
//! assert_eq!((fixed.status, fixed.paths), (Status::Passed, 2));
//! assert_eq!(sampling.seeded_samples, 0); // DFS exhausted both orders.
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
//! # Generate from a precondition
//!
//! [`requires!`] takes typed names and a Rust expression. The property
//! tester can use integer bounds, comparisons, safe sums and differences,
//! and collection lengths to generate candidates. [`Cases::requires`]
//! takes a runtime closure, which can only filter existing candidates.
//!
//! ```
//! use verificable::testing::cases::{Generation, requires};
//!
//! let batch = requires!(|x: u64, y: u64|
//!     (1..=9999).contains(&x) && (1..=9999).contains(&y) && x + y == 10_000
//! ).seed(42).prepare();
//! assert_eq!(batch.generation, Some(Generation::Direct));
//! assert_eq!(batch.inputs().len(), 32);
//! assert!(batch.inputs().all(|&(x, y)| x > 0 && y > 0 && x + y == 10_000));
//! ```
//!
//! Every candidate and every changed input tried during shrinking must
//! satisfy the original Rust condition. A supported prefix followed by
//! other tests yields [`Generation::Partial`]. A condition the generator
//! cannot use yields [`Generation::Filter`]. Check [`Batch::error`] and
//! [`Batch::exhausted`] when iterating over inputs directly.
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
//! [`Limits::seeded_sample_limit`] is a per-plan upper bound. Use
//! [`Batch::check_with_sampling`] to count the seeded paths actually tried.
//! Each input starts sampling with its own two round-robin orders.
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
//! [`requires!`] checks the raw boundaries of the arguments, including
//! opposing limits for each pair. Partial generation repeats these checks
//! inside the supported prefix. These checks are counted in [`Batch::probes`]
//! and never start a path. For one, two, three to four or five to eight
//! arguments there are 4, 6, 8 or 10 checks per set, at most 20 in total.
//! A zero case or attempt budget skips these checks.
//! A precondition panic that unwinds yields [`Status::Error`]. Probes
//! cannot catch every bad input.
//!
//! Only run trusted generators, predicates, models and observers. Calls
//! must be deterministic and return. A step budget cannot interrupt one.

mod input;
mod model;
mod recording;
mod report;
mod required;
#[cfg(test)]
mod tests;

pub use super::generation::Generation;
pub use crate::requires;
pub use input::{Arbitrary, Generator};
pub use model::ModelFailure;
pub(super) use recording::Observed;
pub use recording::{Failure, ReplayError};
pub use report::{Execution, Interruption, Report, Sampling, Shrink, Status};
use required::Conditions;
#[doc(hidden)]
pub use required::{Argument as __Argument, guided as __guided};

use super::{
    harness::choices::Rng,
    schedule::{Limits, ROUND_ROBINS, Seed},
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
    /// [`Batch::probes`] and [`Self::shrink`] are separate bounds.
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

enum Inputs<'a, C> {
    Fixed(Vec<C>),
    Generated(Draw<'a, C>, Option<usize>),
}

/// Build a reusable batch with [`Cases::fixed`], [`Cases::any`],
/// [`Cases::generate`] or [`requires!`]. Call [`Cases::prepare`] once
/// to share inputs.
#[must_use]
pub struct Cases<'a, C> {
    inputs: Inputs<'a, C>,
    conditions: Conditions<'a, C>,
    config: Config,
}

impl<'a> Cases<'a, ()> {
    /// Generate signed and unsigned integers through 128 bits, booleans,
    /// vectors and tuples of up to eight fields. Each vector holds at
    /// most 300 elements, with at most 2400 across one input including
    /// nested vectors.
    pub fn any<C: Arbitrary + 'a>() -> Cases<'a, C> {
        Cases {
            inputs: Inputs::Generated(Box::new(C::generate), C::SIZE),
            conditions: Conditions::new(),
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
            conditions: Conditions::new(),
            config,
        }
    }

    /// Draw the all-zero, maximum, one, maximum-minus-one and two mixed
    /// boundary cases first, then use the property tester's random draws.
    pub fn generate(draw: impl Fn(&mut Generator) -> C + 'a) -> Self {
        Self {
            inputs: Inputs::Generated(Box::new(draw), None),
            conditions: Conditions::new(),
            config: Config::default(),
        }
    }

    /// Filter inputs and shrink candidates at runtime. Calling this again
    /// replaces only this filter. A [`requires!`] condition still applies.
    pub fn requires(mut self, predicate: impl Fn(&C) -> bool + 'a) -> Self {
        self.conditions.filter = Some(Box::new(predicate));
        self
    }

    /// Check a recorded input against today's precondition and, for fixed
    /// cases, the supplied list. This never calls a generator or resolves
    /// a seed. It cannot tell whether a custom generator could have produced
    /// the input. Use a model identity that changes with the contract.
    ///
    /// ```
    /// use verificable::testing::cases::requires;
    ///
    /// let cases = requires!(|a: u64, b: u64| a < b);
    /// assert_eq!(cases.accepts(&(2, 3)), Ok(true));
    /// assert_eq!(cases.accepts(&(2, 2)), Ok(false));
    /// ```
    pub fn accepts(&self, input: &C) -> Result<bool, String>
    where
        C: PartialEq,
    {
        if let Inputs::Fixed(values) = &self.inputs
            && !values.contains(input)
        {
            return Ok(false);
        }
        self.conditions.admits(input)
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
            conditions,
        } = self;
        let seed = config.seed.resolve();
        let mut batch = Batch {
            seed,
            attempts: 0,
            rejected: 0,
            duplicates: 0,
            exhausted: false,
            generation: conditions.generation(),
            probes: 0,
            error: None,
            entries: Vec::new(),
            draw: None,
            conditions,
            config,
        };
        match inputs {
            Inputs::Fixed(inputs) => {
                batch.exhausted = inputs.len() > config.attempts;
                for input in inputs.into_iter().take(config.attempts) {
                    batch.add(input, None);
                    if batch.error.is_some() {
                        break;
                    }
                }
                batch.exhausted |= batch.rejected > 0 && batch.entries.is_empty();
            }
            Inputs::Generated(draw, size) => {
                let goal = config.cases.min(size.unwrap_or(usize::MAX));
                let mut rng = Rng::new(seed);
                if goal > 0 && config.attempts > 0 {
                    batch.probe();
                }
                while batch.error.is_none()
                    && batch.entries.len() < goal
                    && batch.attempts < config.attempts
                {
                    let mut g = Generator::new(batch.attempts, rng.next());
                    let input = draw(&mut g);
                    batch.add(input, Some(g.choices()));
                }
                batch.exhausted = batch.entries.len() < goal;
                batch.draw = Some(draw);
            }
        }
        if batch.error.is_some() {
            batch.entries.clear();
            batch.exhausted = false;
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
    /// How a precondition guided generation. None without a precondition.
    pub generation: Option<Generation>,
    /// Up to ten raw and ten inferred boundary checks, outside `attempts`.
    pub probes: usize,
    /// No plans are returned after a precondition panics.
    pub error: Option<String>,
    /// The attempt budget was insufficient or every fixed input was rejected.
    pub exhausted: bool,
    entries: Vec<Entry<C>>,
    draw: Option<Draw<'a, C>>,
    conditions: Conditions<'a, C>,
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

fn split_paths(limits: Limits, capacity: usize) -> (usize, usize) {
    // A u128 holds two usize counts and the rounded product even on 64-bit
    // targets. No addition or multiplication of user limits may wrap.
    let requested = limits.paths as u128 + limits.samples as u128;
    if requested <= capacity as u128 {
        return (limits.paths, limits.samples);
    }
    let first_seeded = ROUND_ROBINS + 1;
    if limits.paths == 0 || limits.samples == 0 || capacity <= first_seeded {
        let paths = limits.paths.min(capacity);
        return (paths, capacity - paths);
    }
    let share = (capacity as u128 * limits.samples as u128 + requested / 2) / requested;
    let samples = (share as usize)
        .max(first_seeded.min(limits.samples))
        .min(capacity - 1);
    (capacity - samples, samples)
}

impl<C> Batch<'_, C> {
    fn add(&mut self, input: C, choices: Option<Vec<u64>>)
    where
        C: Eq,
    {
        self.attempts += 1;
        match self.conditions.admits(&input) {
            Err(message) => self.error = Some(message),
            Ok(false) => self.rejected += 1,
            Ok(true) if choices.is_some() && self.entries.iter().any(|e| e.input == input) => {
                self.duplicates += 1;
            }
            Ok(true) => self.entries.push(Entry { input, choices }),
        }
    }

    /// All accepted inputs, including any with no budget left to run.
    pub fn inputs(&self) -> impl ExactSizeIterator<Item = &C> {
        self.entries.iter().map(|e| &e.input)
    }

    /// Reserve each input's share before running any model. The same plans
    /// apply even if another executor finishes its paths sooner. Each path
    /// reserves its full step limit. Under pressure, split slots in the
    /// requested ratio, rounded to the nearest sample. With both modes
    /// enabled and at least four slots, keep at least one systematic path,
    /// both round robins and one seeded draw, subject to each mode's cap.
    /// For one to three slots systematic paths keep priority. A smaller
    /// number of plans than inputs signals interruption.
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
                let (paths, samples) = split_paths(limits, capacity);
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
    #[cfg(feature = "tokio")]
    pub(super) fn declared_seed(&self) -> Option<u64> {
        match self.config.seed {
            Seed::Random => None,
            Seed::Fixed(n) => Some(n),
            Seed::Default => Some(0),
        }
    }

    // A real Tokio runtime samples one execution per input. Keep zero
    // budgets and the global bounds, without requesting scheduled paths.
    #[cfg(feature = "tokio")]
    pub(super) fn input_only(mut self) -> Self {
        let limits = &mut self.config.limits;
        limits.samples = usize::from(limits.paths > 0 || limits.samples > 0);
        limits.paths = 0;
        self
    }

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
