//! Deterministic interleavings at explicit choice points. A model supplies
//! stable logical thread IDs and executes one operation per choice. For
//! example, an ID can pair the thread number with its next operation.
//! This does not schedule OS threads, model weak memory or prove progress.
//!
//! Use [`explore`] for a bounded search, [`run`] for one seed and [`replay`]
//! for an exact trace. All three need the same deterministic initial state.
use super::harness::choices::Rng;
use std::hash::{BuildHasher, RandomState};

pub mod lean;
pub mod reduction;

#[cfg(test)]
mod tests;

/// Resolve once before a run to log the numeric seed immediately.
#[derive(Clone, Copy, Debug, Default)]
pub enum Seed {
    #[default]
    Default,
    Fixed(u64),
    Random,
}

impl From<u64> for Seed {
    fn from(seed: u64) -> Self {
        Self::Fixed(seed)
    }
}

impl Seed {
    /// A fresh standard-library hash key supplies randomness for testing.
    pub fn resolve(self) -> u64 {
        self.resolve_with(|| RandomState::new().hash_one(()))
    }

    fn resolve_with(self, draw: impl FnOnce() -> u64) -> u64 {
        match self {
            Self::Default => 0,
            Self::Fixed(n) => n,
            Self::Random => draw(),
        }
    }
}

/// Each method must return. The step limit cannot interrupt a call.
pub trait Model {
    type Id: Copy + Ord;
    type Failure;

    /// Run deterministic setup before the first choice of each path.
    /// Failure here has an empty trace.
    fn prepare(&mut self) -> Result<(), Self::Failure> {
        Ok(())
    }

    /// `None` when finished, an empty set when unfinished but all waiting.
    /// The order of the IDs does not matter.
    fn runnable(&self) -> Option<Vec<Self::Id>>;

    /// Perform one read, one CAS attempt, one critical section, etc.
    /// An error ends this path and keeps the decision that exposed it.
    fn step(&mut self, id: Self::Id) -> Result<(), Self::Failure>;
}

/// One choice, including forced moves. The runnable set is sorted and unique.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Decision<I> {
    pub runnable: Vec<I>,
    pub chosen: I,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mismatch {
    Truncated,
    Trailing,
    RunnableChanged,
    NotRunnable,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<E> {
    Complete,
    Blocked,
    StepLimit,
    Failed(E),
    Diverged(Mismatch),
}

/// Only executed decisions are in the trace. Its length is the index of
/// the first mismatch on a diverging replay.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct Run<I, E> {
    /// Present for a seeded run. Replay and systematic choices use no seed.
    pub seed: Option<u64>,
    pub trace: Vec<Decision<I>>,
    pub outcome: Outcome<E>,
}

/// Draw one schedule from a seed, up to `limit` steps.
pub fn run<M: Model>(model: &mut M, seed: impl Into<Seed>, limit: usize) -> Run<M::Id, M::Failure> {
    let seed = seed.into().resolve();
    let mut rng = Rng::new(seed);
    let mut path = drive(model, limit, &[], |ready| {
        Some(rng.up_to(ready.len() as u64 - 1) as usize)
    });
    path.seed = Some(seed);
    path
}

/// Consume exactly the recorded decisions. Never draw or fill in a choice.
pub fn replay<M: Model>(model: &mut M, trace: &[Decision<M::Id>]) -> Run<M::Id, M::Failure> {
    drive(model, usize::MAX, trace, |_| None)
}

pub(super) fn drive<M: Model>(
    model: &mut M,
    limit: usize,
    prefix: &[Decision<M::Id>],
    mut next: impl FnMut(&[M::Id]) -> Option<usize>,
) -> Run<M::Id, M::Failure> {
    use Outcome::*;
    let mut trace = Vec::new();
    let mut progress = model.prepare();
    let mut outcome = loop {
        if let Err(error) = progress {
            break Failed(error);
        }
        let Some(mut runnable) = model.runnable() else {
            break Complete;
        };
        if runnable.is_empty() {
            break Blocked;
        }
        if trace.len() == limit {
            break StepLimit;
        }
        runnable.sort_unstable();
        runnable.dedup();
        let chosen = if let Some(expected) = prefix.get(trace.len()) {
            if expected.runnable != runnable {
                break Diverged(Mismatch::RunnableChanged);
            }
            if !runnable.contains(&expected.chosen) {
                break Diverged(Mismatch::NotRunnable);
            }
            expected.chosen
        } else if let Some(i) = next(&runnable) {
            runnable[i]
        } else {
            break Diverged(Mismatch::Truncated);
        };
        trace.push(Decision { runnable, chosen });
        progress = model.step(chosen);
    };
    if trace.len() < prefix.len() && !matches!(outcome, Diverged(_)) {
        outcome = Diverged(Mismatch::Trailing);
    }
    Run {
        seed: None,
        trace,
        outcome,
    }
}

/// Counts include failed paths. Samples can repeat a previous path.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Search<I, E> {
    /// Seed for the entire search, even if the first path was interrupted.
    pub seed: u64,
    pub paths: usize,
    /// Finished samples, including round robins and failures. An interrupted
    /// path is separate, even when it was drawn from the seed.
    pub samples: usize,
    /// The systematic path budget ran out with work left. This can be
    /// true even if sampling was disabled.
    pub truncated: bool,
    pub failures: usize,
    pub first_failure: Option<Run<I, E>>,
    /// A blocked, overlong or inconsistent run stopped the search.
    pub interrupted: Option<Run<I, E>>,
}

impl<I, E> Search<I, E> {
    /// Finished samples drawn from the seed for this one search. A new
    /// search starts with its own pair of round-robin orders.
    pub fn seeded_samples(&self) -> usize {
        self.samples.saturating_sub(ROUND_ROBINS)
    }

    /// Every branch ended in completion or an explicit model failure.
    pub fn exhaustive(&self) -> bool {
        !self.truncated && self.interrupted.is_none()
    }
}

// Increment the last choice with an unvisited sibling, dropping its suffix.
fn advance<I: Copy + Ord>(trace: &mut Vec<Decision<I>>) -> bool {
    while let Some(last) = trace.last_mut() {
        if let Some(&id) = last.runnable.iter().find(|&&id| id > last.chosen) {
            last.chosen = id;
            return true;
        }
        trace.pop();
    }
    false
}

const PATHS: usize = 4096;
const SAMPLES: usize = 128;
pub(super) const ROUND_ROBINS: usize = 2;
pub(super) const STEPS: usize = 256;

/// Per-model budgets. Each path starts from a fresh model, including samples.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// Maximum depth-first paths. Zero skips straight to sampling.
    pub paths: usize,
    /// Additional paths to sample only if unexplored branches remain.
    /// The first two slots are for round robin in opposite directions.
    pub samples: usize,
    /// Maximum decisions per path, including forced choices.
    pub steps: usize,
}

impl Limits {
    /// Maximum samples drawn from the seed after both round robins. An
    /// exhaustive or interrupted search may use fewer. For finished draws,
    /// see [`Search::seeded_samples`].
    pub fn seeded_sample_limit(&self) -> usize {
        self.samples.saturating_sub(ROUND_ROBINS)
    }
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            paths: PATHS,
            samples: SAMPLES,
            steps: STEPS,
        }
    }
}

// Run each thread ready at the start of a round once, skipping any that
// have since blocked. Newly enabled operations wait for the next round.
fn round_robin<M: Model>(model: &mut M, reverse: bool, steps: usize) -> Run<M::Id, M::Failure> {
    let mut round = Vec::new();
    drive(model, steps, &[], |ready| {
        loop {
            if round.is_empty() {
                round.extend_from_slice(ready);
                if !reverse {
                    round.reverse();
                }
            }
            if let Ok(i) = ready.binary_search(&round.pop()?) {
                return Some(i);
            }
        }
    })
}

/// Start a fresh model for each path. Try up to 4096 paths depth first.
/// If alternatives remain, try round robin in both directions and 126
/// samples from seed zero. Each path gets at most 256 steps. Check both
/// [`Search::exhaustive`] and failures.
pub fn explore<M: Model>(start: impl FnMut() -> M) -> Search<M::Id, M::Failure> {
    explore_with(start, |_, _| {})
}

/// As [`explore`], with access to each final state and its trace before
/// moving to the next path. The last visit can be an interruption.
pub fn explore_with<M: Model>(
    start: impl FnMut() -> M,
    visit: impl FnMut(&M, &Run<M::Id, M::Failure>),
) -> Search<M::Id, M::Failure> {
    explore_seeded(Seed::default(), start, visit)
}

/// Choose the sample seed. The systematic prefix is independent of it.
pub fn explore_seeded<M: Model>(
    seed: impl Into<Seed>,
    start: impl FnMut() -> M,
    visit: impl FnMut(&M, &Run<M::Id, M::Failure>),
) -> Search<M::Id, M::Failure> {
    explore_bounded(seed, Limits::default(), start, visit)
}

/// As [`explore_seeded`], with explicit [`Limits`]. The first two samples
/// are round-robin orders in opposite directions. Further samples draw
/// from the seed. With no path or sample budget, no model is created and
/// [`Search::exhaustive`] is false.
pub fn explore_bounded<M: Model>(
    seed: impl Into<Seed>,
    limits: Limits,
    mut start: impl FnMut() -> M,
    mut visit: impl FnMut(&M, &Run<M::Id, M::Failure>),
) -> Search<M::Id, M::Failure> {
    let mut search = Search {
        seed: seed.into().resolve(),
        paths: 0,
        samples: 0,
        truncated: limits.paths == 0,
        failures: 0,
        first_failure: None,
        interrupted: None,
    };
    let mut prefix = Vec::new();
    let mut seeds = Rng::new(search.seed);
    for i in 0..limits.paths.saturating_add(limits.samples) {
        let mut model = start();
        let path = if i < limits.paths {
            drive(&mut model, limits.steps, &prefix, |_| Some(0))
        } else if i - limits.paths < ROUND_ROBINS {
            round_robin(&mut model, i - limits.paths == 1, limits.steps)
        } else {
            run(&mut model, seeds.next(), limits.steps)
        };
        visit(&model, &path);
        match path.outcome {
            Outcome::Complete => {}
            Outcome::Failed(_) => search.failures += 1,
            _ => {
                search.interrupted = Some(path);
                break;
            }
        }
        search.paths += 1;
        search.samples += usize::from(i >= limits.paths);
        let keep = matches!(path.outcome, Outcome::Failed(_)) && search.first_failure.is_none();
        if keep {
            prefix = path.trace.clone();
            search.first_failure = Some(path);
        } else {
            prefix = path.trace;
        }
        if i < limits.paths {
            if !advance(&mut prefix) {
                break;
            }
            search.truncated = search.paths == limits.paths;
        }
    }
    search
}
