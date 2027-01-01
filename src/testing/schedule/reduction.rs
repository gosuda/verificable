//! Opt-in dynamic partial-order reduction by depth-first search with sleep sets.
//! The ordinary [scheduler](super) and [replay](super::replay) are unchanged.
//!
//! At each prefix, an already explored sibling can sleep across a step
//! independent of it. Trying it next would reproduce an earlier order up to
//! adjacent independent swaps. A later conflict wakes it, even if the two
//! workers initially touched disjoint keys. A prefix with only sleeping
//! choices is redundant, never a deadlock. No states or workers are merged.
//!
//! # Independence contract
//!
//! Use a finite deterministic model with stable worker IDs. Clones must be
//! isolated snapshots, including pending events, monitors and fault history.
//! Two enabled steps of different workers with known effects are independent
//! when both are reads or their keys differ. Declaring this promises that
//!
//! - each preserves the other's enabledness, identity and next access,
//! - neither can fail before or after the other, and
//! - both orders lead to equivalent states, with identical future choices,
//!   observations, violations and deadlocks.
//!
//! Use [`Access::Unknown`] whenever this cannot be justified, including
//! changes to another worker's enabledness, clocks, timers, cancellation,
//! fault decisions, multi-key operations and external observations. A false
//! declaration can hide a failure. Only observations invariant under these
//! swaps are covered. Encode order-sensitive properties in the model and
//! declare the relevant conflicts. No coverage claim extends to OS threads,
//! real Tokio schedules or liveness.

use super::{Decision, Limits, Outcome, Run};
use std::collections::BTreeMap;

/// The shared effect of one enabled step, including any relevant checks.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Access<K> {
    #[default]
    Unknown,
    Read(K),
    Write(K),
}

impl<K: Eq> Access<K> {
    fn independent(&self, other: &Self) -> bool {
        use Access::*;
        match (self, other) {
            (Unknown, _) | (_, Unknown) => false,
            (Read(_), Read(_)) => true,
            (Write(a), Read(b) | Write(b)) | (Read(a), Write(b)) => a != b,
        }
    }
}

/// A [scheduler model](super::Model) opting into the [independence contract](self).
pub trait Model: super::Model + Clone {
    type Key: Ord + Clone;

    /// Describe the next step without running it or changing the model.
    fn access(&self, _id: Self::Id) -> Access<Self::Key> {
        Access::Unknown
    }
}

/// Counts for one sleep-set search. A complete search can still find failures.
/// Step and pruning counters saturate at [`usize::MAX`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[must_use]
pub struct Report {
    /// Concrete visits, including failures, deadlocks and step-limited prefixes.
    pub paths: usize,
    /// Actual step calls. Shared prefixes run once, including work that
    /// eventually reaches only sleeping choices.
    pub steps: usize,
    /// Choices skipped at visited prefixes. Each can stand for many paths.
    pub pruned: usize,
    /// Covered every terminal class under the declared independence contract.
    pub exhaustive: bool,
    /// A step limit or a path limit with pending work interrupted exploration.
    pub truncated: bool,
    /// An unknown access disabled reduction for at least one choice point.
    pub fallback: bool,
}

struct Branch<M: Model> {
    model: M,
    depth: usize,
    runnable: Vec<M::Id>,
    pending: Vec<(M::Id, Access<M::Key>)>,
    asleep: Vec<(M::Id, Access<M::Key>)>,
}

impl<M: Model> Branch<M> {
    fn new(
        model: M,
        depth: usize,
        mut runnable: Vec<M::Id>,
        sleep: &BTreeMap<M::Id, Access<M::Key>>,
        report: &mut Report,
    ) -> Self {
        runnable.sort_unstable();
        runnable.dedup();
        let mut pending = Vec::new();
        let mut asleep = Vec::new();
        for &id in runnable.iter().rev() {
            let access = model.access(id);
            if access == Access::Unknown {
                report.fallback = true;
                asleep.clear();
                pending = runnable
                    .iter()
                    .rev()
                    .map(|&id| (id, Access::Unknown))
                    .collect();
                break;
            }
            if sleep.get(&id) == Some(&access) {
                asleep.push((id, access));
            } else {
                pending.push((id, access));
            }
        }
        report.pruned = report.pruned.saturating_add(asleep.len());
        Self {
            model,
            depth,
            runnable,
            pending,
            asleep,
        }
    }
}

fn ready<M: Model>(
    model: &M,
    progress: Result<(), M::Failure>,
    at_limit: bool,
) -> Result<Vec<M::Id>, Outcome<M::Failure>> {
    progress.map_err(Outcome::Failed)?;
    let runnable = model.runnable().ok_or(Outcome::Complete)?;
    if runnable.is_empty() {
        Err(Outcome::Blocked)
    } else if at_limit {
        Err(Outcome::StepLimit)
    } else {
        Ok(runnable)
    }
}

/// Prepare once and fork snapshots at choices. If any enabled access is
/// unknown, try all choices at that prefix and pass on no sleepers. Reduction
/// can resume at later prefixes. A deadlock ends just its own path.
///
/// [`Limits::steps`] bounds each trace and [`Limits::paths`] bounds visits.
/// Zero paths skips setup. Pending alternatives at the cap count as truncated
/// even if further work might prune them. [`Limits::samples`] is ignored.
/// These limits do not bound the total step count by their product. Visiting
/// prefixes that end in sleeping choices can still take exponential work.
/// Each model call must return.
///
/// Save the full [`Run`] and relevant model observations in `visit`. Use
/// [`super::replay`] on a fresh model and compare observations separately.
/// A step-limited prefix is incomplete and cannot replay as a terminal run.
pub fn explore<M: Model>(
    limits: Limits,
    mut start: impl FnMut() -> M,
    mut visit: impl FnMut(&M, &Run<M::Id, M::Failure>),
) -> Report {
    let mut report = Report::default();
    if limits.paths == 0 {
        report.truncated = true;
        return report;
    }
    let mut stack = Vec::new();
    let mut trace = Vec::new();
    let mut sleep = BTreeMap::new();
    let mut model = start();
    let mut progress = model.prepare();
    loop {
        match ready(&model, progress, trace.len() == limits.steps) {
            Ok(runnable) => {
                let branch = Branch::new(model, trace.len(), runnable, &sleep, &mut report);
                if !branch.pending.is_empty() {
                    stack.push(branch);
                }
            }
            Err(outcome) => {
                report.truncated |= matches!(outcome, Outcome::StepLimit);
                report.paths += 1;
                let run = Run {
                    seed: None,
                    trace,
                    outcome,
                };
                visit(&model, &run);
                trace = run.trace;
            }
        }
        let Some(mut branch) = stack.pop() else { break };
        if report.paths == limits.paths {
            report.truncated = true;
            break;
        }
        trace.truncate(branch.depth);
        let (chosen, access) = branch.pending.pop().expect("pending choice");
        sleep = branch
            .asleep
            .iter()
            .filter(|(_, other)| access.independent(other))
            .cloned()
            .collect();
        let runnable;
        if branch.pending.is_empty() {
            model = branch.model;
            runnable = branch.runnable;
        } else {
            if access != Access::Unknown {
                branch.asleep.push((chosen, access));
            }
            model = branch.model.clone();
            runnable = branch.runnable.clone();
            stack.push(branch);
        }
        trace.push(Decision { runnable, chosen });
        report.steps = report.steps.saturating_add(1);
        progress = model.step(chosen);
    }
    report.exhaustive = !report.truncated;
    report
}
