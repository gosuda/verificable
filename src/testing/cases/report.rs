use super::{Batch, Generation, Plan};
use crate::testing::schedule::{Limits, Mismatch, Outcome, Run, Search};

/// Only `Passed` and `Sampled` describe successful tests. Neither is a proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// All orders of every admitted fixed input completed.
    Passed,
    /// Generated inputs or sampled orders completed without a failure.
    Sampled,
    /// No input was requested or an executor ran no paths.
    Empty,
    /// Too few distinct inputs survived the precondition and attempt limit.
    Exhausted,
    /// See [`Report::interruption`] for why the search stopped.
    Interrupted,
    /// A precondition panicked or an executor failed or gave inconsistent results.
    Error,
    /// At least one model violation was observed.
    Failed,
}

/// Why a requested input or order was not completed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Interruption {
    /// An admitted input had no path or step capacity left to start it.
    Budget,
    /// Orders remained after the systematic prefix without a full sample.
    PathLimit,
    /// The path reached its step bound with runnable work left.
    StepLimit,
    /// The model has unfinished work and no runnable task.
    Blocked,
    /// A repeated prefix no longer matched its recorded decisions.
    Diverged(Mismatch),
    /// An external executor reported an interruption without a cause.
    External,
}

/// One input's execution. An external runner keeps its native failure
/// record in `F`. Return tool errors separately via [`Batch::run`].
#[derive(Debug, PartialEq, Eq)]
pub struct Execution<F> {
    /// Path starts, including a possible final interrupted path.
    pub paths: usize,
    /// Completed samples (including failures).
    pub samples: usize,
    /// Decisions taken across all paths, including an interrupted one.
    pub steps: usize,
    pub exhaustive: bool,
    pub interrupted: bool,
    /// Reason for an interrupted last path. External executors may use
    /// `None` if unknown, which the report marks [`Interruption::External`].
    pub interruption: Option<Interruption>,
    pub failures: usize,
    pub first_failure: Option<F>,
}

impl<F> Execution<F> {
    /// Summarize a [`crate::testing::schedule::explore_bounded`] call.
    /// Sum `run.trace.len()` in its visitor to get `steps`. Convert the
    /// first failing run to an owned recording before dropping the model.
    pub fn from_search<I, E>(
        search: Search<I, E>,
        steps: usize,
        record: impl FnOnce(Run<I, E>) -> F,
    ) -> Self {
        let interruption = search.interrupted.as_ref().map(|run| match &run.outcome {
            Outcome::Blocked => Interruption::Blocked,
            Outcome::StepLimit => Interruption::StepLimit,
            Outcome::Diverged(reason) => Interruption::Diverged(reason.clone()),
            Outcome::Complete | Outcome::Failed(_) => Interruption::External,
        });
        let interrupted = interruption.is_some();
        Self {
            paths: search.paths + usize::from(interrupted),
            samples: search.samples,
            steps,
            exhaustive: search.exhaustive(),
            interrupted,
            interruption,
            failures: search.failures,
            first_failure: search.first_failure.map(record),
        }
    }

    fn valid(&self, limits: Limits) -> bool {
        let Some(ended) = self.paths.checked_sub(usize::from(self.interrupted)) else {
            return false;
        };
        self.paths <= limits.paths.saturating_add(limits.samples)
            && self.samples <= ended.min(limits.samples)
            && ended - self.samples <= limits.paths
            && self.steps <= self.paths.saturating_mul(limits.steps)
            && self.failures <= ended
            && (self.interrupted || self.interruption.is_none())
            && (self.failures > 0) == self.first_failure.is_some()
            && !(self.exhaustive && (self.samples > 0 || self.interrupted))
    }
}

/// Actual seeded paths across the inputs visited by [`Batch::check_with_sampling`].
/// Excludes round robins, input generation, shrinking and exact replay.
/// A custom [`Batch::run`] executor can have its own sampling policy.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Sampling {
    /// Seeded starts, including a possible final interrupted path.
    pub seeded_starts: usize,
    /// Seeded paths that completed or failed, a subset of [`Report::samples`].
    pub seeded_samples: usize,
}

impl Sampling {
    pub(in crate::testing) fn observe<I, E>(&mut self, run: &Run<I, E>) {
        if run.seed.is_some() {
            self.seeded_starts += 1;
            self.seeded_samples += usize::from(matches!(
                run.outcome,
                Outcome::Complete | Outcome::Failed(_)
            ));
        }
    }
}

/// Extra work spent reducing the first failure, separate from search counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Shrink {
    /// Includes duplicate or inadmissible candidates that started no path.
    pub attempts: usize,
    pub paths: usize,
    pub steps: usize,
    /// The candidate, path or step budget stopped simplification.
    pub limited: bool,
}

/// Check `status` even when no failure was recorded. The path and step
/// limits apply to the sum of the search and [`Shrink`] counters.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Report<F> {
    pub status: Status,
    pub seed: u64,
    /// Number of inputs for which a path was started.
    pub inputs: usize,
    pub attempts: usize,
    pub rejected: usize,
    pub duplicates: usize,
    /// How the condition guided the batch. None without a precondition.
    pub generation: Option<Generation>,
    /// Additional boundary checks, separate from attempts and paths.
    pub probes: usize,
    pub exhausted: bool,
    pub paths: usize,
    /// Finished samples, including failures. The built-in scheduler starts
    /// with up to two round robins per input. See [`Sampling`] for seeded draws.
    pub samples: usize,
    pub steps: usize,
    pub failures: usize,
    pub interrupted: bool,
    /// Present exactly when `interrupted` is true, including when a
    /// violation on an earlier path took precedence in [`Self::status`].
    pub interruption: Option<Interruption>,
    pub error: Option<String>,
    /// First violation in search order. Never overwritten by shrinking.
    pub first_failure: Option<F>,
    /// Only present when a simpler failure was actually observed.
    pub shrunk: Option<F>,
    pub shrink: Shrink,
}

impl<C> Batch<'_, C> {
    /// Execute the reserved plans in order. Stop after the first input
    /// with a violation, interruption, empty execution or tool error.
    /// The failure can borrow the plan's input from the batch, so the
    /// executor can count every path before formatting its first failure.
    /// External executors must enforce each [`Plan`]'s limits themselves.
    /// A non-exhaustive run must finish both the systematic prefix and
    /// all requested samples to count as a sampled pass.
    pub fn run<'a, F>(
        &'a self,
        mut execute: impl FnMut(Plan<'a, C>) -> Result<Execution<F>, String>,
    ) -> Report<F> {
        let mut report = Report {
            status: Status::Empty,
            seed: self.seed,
            inputs: 0,
            attempts: self.attempts,
            rejected: self.rejected,
            duplicates: self.duplicates,
            generation: self.generation,
            probes: self.probes,
            exhausted: self.exhausted,
            paths: 0,
            samples: 0,
            steps: 0,
            failures: 0,
            interrupted: false,
            interruption: None,
            error: self.error.clone(),
            first_failure: None,
            shrunk: None,
            shrink: Shrink::default(),
        };
        if report.error.is_some() {
            report.status = Status::Error;
            return report;
        }
        for plan in self.plans() {
            let limits = plan.limits;
            let result = match execute(plan) {
                Ok(result) if result.valid(limits) => result,
                result => {
                    report.error = Some(result.err().unwrap_or_else(|| {
                        "inconsistent execution or exceeded schedule budget".to_owned()
                    }));
                    report.status = Status::Error;
                    return report;
                }
            };
            if result.paths == 0 {
                report.status = Status::Empty;
                return report;
            }
            report.inputs += 1;
            report.paths += result.paths;
            report.samples += result.samples;
            report.steps += result.steps;
            report.failures += result.failures;
            let sampled = result.samples > 0
                && result.samples == limits.samples
                && result.paths - result.samples == limits.paths;
            report.interruption = if result.interrupted {
                Some(result.interruption.unwrap_or(Interruption::External))
            } else if !result.exhaustive && !sampled {
                Some(Interruption::PathLimit)
            } else {
                None
            };
            report.interrupted = report.interruption.is_some();
            if result.first_failure.is_some() {
                report.first_failure = result.first_failure;
                report.status = Status::Failed;
                return report;
            }
            if report.interrupted {
                break;
            }
        }
        if !report.interrupted && report.inputs < self.entries.len() {
            report.interruption = Some(Interruption::Budget);
            report.interrupted = true;
        }
        report.status = if report.interrupted {
            Status::Interrupted
        } else if report.exhausted {
            Status::Exhausted
        } else if report.paths == 0 {
            Status::Empty
        } else if report.samples > 0 || self.draw.is_some() {
            Status::Sampled
        } else {
            Status::Passed
        };
        report
    }
}
