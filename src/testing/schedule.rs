//! Deterministic interleavings at explicit choice points. A model supplies
//! stable logical thread IDs and executes one operation per choice. For
//! example, an ID can pair the thread number with its next operation.
//! This does not schedule OS threads, model weak memory or prove progress.
//!
//! Use [`explore`] for a bounded search, [`run`] for one seed and [`replay`]
//! for an exact trace. All three need the same deterministic initial state.
use super::harness::choices::Rng;

#[cfg(test)]
mod tests;

/// Each method must return. The step limit cannot interrupt a call.
pub trait Model {
    type Id: Copy + Ord;
    type Failure;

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
    pub trace: Vec<Decision<I>>,
    pub outcome: Outcome<E>,
}

/// Draw one schedule from a seed, up to `limit` steps.
pub fn run<M: Model>(model: &mut M, seed: u64, limit: usize) -> Run<M::Id, M::Failure> {
    let mut rng = Rng::new(seed);
    drive(
        model,
        limit,
        &[],
        |n| Some(rng.up_to(n as u64 - 1) as usize),
    )
}

/// Consume exactly the recorded decisions. Never draw or fill in a choice.
pub fn replay<M: Model>(model: &mut M, trace: &[Decision<M::Id>]) -> Run<M::Id, M::Failure> {
    drive(model, usize::MAX, trace, |_| None)
}

fn drive<M: Model>(
    model: &mut M,
    limit: usize,
    prefix: &[Decision<M::Id>],
    mut next: impl FnMut(usize) -> Option<usize>,
) -> Run<M::Id, M::Failure> {
    use Outcome::*;
    let mut trace = Vec::new();
    let mut outcome = loop {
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
        } else if let Some(i) = next(runnable.len()) {
            runnable[i]
        } else {
            break Diverged(Mismatch::Truncated);
        };
        trace.push(Decision { runnable, chosen });
        if let Err(error) = model.step(chosen) {
            break Failed(error);
        }
    };
    if trace.len() < prefix.len() && !matches!(outcome, Diverged(_)) {
        outcome = Diverged(Mismatch::Trailing);
    }
    Run { trace, outcome }
}

/// Counts include failed paths. Samples can repeat a previous path.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Search<I, E> {
    pub paths: usize,
    pub samples: usize,
    pub failures: usize,
    pub first_failure: Option<Run<I, E>>,
    /// A blocked, overlong or inconsistent run stopped the search.
    pub interrupted: Option<Run<I, E>>,
}

impl<I, E> Search<I, E> {
    /// Every branch ended in completion or an explicit model failure.
    pub fn exhaustive(&self) -> bool {
        self.samples == 0 && self.interrupted.is_none()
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
const STEPS: usize = 256;

/// Start a fresh model for each path. Try up to 4096 paths depth first.
/// If alternatives remain, sample 128 schedules from seed zero. Each path
/// gets at most 256 steps. Check both [`Search::exhaustive`] and failures.
pub fn explore<M: Model>(start: impl FnMut() -> M) -> Search<M::Id, M::Failure> {
    explore_with(start, |_, _| {})
}

/// As [`explore`], with access to each final state and its trace before
/// moving to the next path. The last visit can be an interruption.
pub fn explore_with<M: Model>(
    mut start: impl FnMut() -> M,
    mut visit: impl FnMut(&M, &Run<M::Id, M::Failure>),
) -> Search<M::Id, M::Failure> {
    let mut search = Search {
        paths: 0,
        samples: 0,
        failures: 0,
        first_failure: None,
        interrupted: None,
    };
    let mut prefix = Vec::new();
    let mut seeds = Rng::new(0);
    for i in 0..PATHS + SAMPLES {
        let mut model = start();
        let path = if i < PATHS {
            drive(&mut model, STEPS, &prefix, |_| Some(0))
        } else {
            run(&mut model, seeds.next(), STEPS)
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
        search.samples += usize::from(i >= PATHS);
        let keep = matches!(path.outcome, Outcome::Failed(_)) && search.first_failure.is_none();
        if keep {
            prefix = path.trace.clone();
            search.first_failure = Some(path);
        } else {
            prefix = path.trace;
        }
        if i < PATHS && !advance(&mut prefix) {
            break;
        }
    }
    search
}
