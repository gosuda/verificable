//! Run a fresh deterministic schedule model for each concrete input.
//! A passing test describes the paths actually visited, never a proof.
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
pub use recording::{Failure, ReplayError};
pub use report::{Execution, Report, Shrink, Status};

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
