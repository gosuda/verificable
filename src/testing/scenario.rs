//! Minimize a failing sequence of operations by deletion. Assign each
//! occurrence its own ID when generating the input. A retry has a new ID
//! and [requires](Step::requires) the earlier request. Keep the request's
//! business key and arguments in the operation itself.
//!
//! ```
//! use verificable::testing::scenario::{minimize, Outcome, Step, Stop};
//!
//! let steps = [
//!     Step::new(10, 0), // unrelated
//!     Step::new(20, 7),
//!     Step::new(30, 7).requires(20),
//! ];
//! let run = |mut seen: Vec<u8>, input: &[Step<u8>]| {
//!     for step in input {
//!         if seen.contains(&step.operation) {
//!             return Outcome::Failed {
//!                 kind: "duplicate",
//!                 recording: (input.to_vec(), seen, step.id),
//!             };
//!         }
//!         seen.push(step.operation);
//!     }
//!     Outcome::Passed
//! };
//! let report = minimize(&steps, "duplicate", 20, Vec::new, run, |seen, input, saved| {
//!     match run(seen, input) {
//!         Outcome::Failed { kind, recording } if recording == *saved => Ok(kind),
//!         _ => Err("execution changed".into()),
//!     }
//! }).unwrap();
//! assert_eq!(report.stop, Stop::LocalMinimum);
//! assert_eq!(report.reduced, steps[1..]);
//! assert_eq!(report.recording, (steps[1..].to_vec(), vec![7], 30));
//! ```
//!
//! For a [scheduled model](super::cases::Cases::check), retain the original
//! failure. Run each candidate as a fixed input with the original admission
//! rules and use [strict replay](super::cases::Failure::replay_for) on its
//! new recording. See `cargo run --example minimal_scenario`. Deletion
//! preserves the payloads of the surviving steps. A shorter input can
//! have different scheduling decisions and observations.

use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// One occurrence in the input, including prerequisites by stable ID.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Step<T> {
    /// Unique within this sequence. IDs need not be in numerical order.
    pub id: usize,
    pub operation: T,
    /// IDs of steps that must precede this one.
    pub requires: Vec<usize>,
}

impl<T> Step<T> {
    pub fn new(id: usize, operation: T) -> Self {
        Self {
            id,
            operation,
            requires: Vec::new(),
        }
    }

    /// Assign zero-based IDs once, before attempting any deletions.
    pub fn numbered(operations: impl IntoIterator<Item = T>) -> Vec<Self> {
        operations
            .into_iter()
            .enumerate()
            .map(|(id, op)| Self::new(id, op))
            .collect()
    }

    /// Require an earlier occurrence, even when its payload is repeated.
    /// Removing it also removes this step and any transitive dependents.
    #[must_use]
    pub fn requires(mut self, id: usize) -> Self {
        self.requires.push(id);
        self
    }
}

/// Result of evaluating one complete input from fresh state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome<K, R> {
    Passed,
    /// A domain precondition was false, for example a retry changed amount.
    Rejected,
    /// Give distinct violations distinct, stable kinds. Keep observations,
    /// decisions and other details that can change with the input in `recording`.
    Failed {
        kind: K,
        recording: R,
    },
    /// For example, an experiment reached its step bound or failed to start.
    Incomplete(String),
}

/// The original input did not yield a replayable instance of the requested failure.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error<K> {
    #[error("duplicate operation ID {0}")]
    DuplicateId(usize),
    #[error("operation {id} requires {prerequisite}, which must occur earlier")]
    MissingPrerequisite { id: usize, prerequisite: usize },
    #[error("the original sequence passed")]
    Passed,
    #[error("the original sequence was rejected")]
    Rejected,
    #[error("the original sequence exposed a different failure: {0:?}")]
    DifferentFailure(K),
    #[error("the original evaluation was incomplete: {0}")]
    Incomplete(String),
    #[error("the original failure did not replay: {0}")]
    ReplayFailed(String),
}

/// Reason for returning the last replayed failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Stop {
    /// No single deletion, including its dependents, reproduced the failure.
    /// A different group or deletion order may yield a smaller sequence.
    LocalMinimum,
    /// Another candidate remained when the attempt budget ran out.
    AttemptLimit,
    /// A candidate could not be evaluated. No minimality claim is possible.
    Incomplete(String),
    /// A shorter failure did not replay. The previous recording is retained.
    ReplayFailed(String),
}

/// The best confirmed counterexample and work spent finding it. Check
/// `stop` even if the sequence became shorter.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Report<T, R> {
    pub original_len: usize,
    /// May equal the original, including when no candidate could be confirmed.
    pub reduced: Vec<Step<T>>,
    /// Strictly replayed against `reduced` before accepting this sequence.
    pub recording: R,
    /// Candidate evaluations, including rejected and incomplete attempts.
    /// The original evaluation and strict replays are separate.
    pub attempts: usize,
    pub accepted: usize,
    pub passed: usize,
    pub rejected: usize,
    pub other_failures: usize,
    /// Includes the original and any failed candidate replay.
    pub replays: usize,
    pub stop: Stop,
}

impl<T, R> Report<T, R> {
    pub fn reduced_len(&self) -> usize {
        self.reduced.len()
    }
}

fn validate<T, K>(steps: &[Step<T>]) -> Result<(), Error<K>> {
    let mut seen = BTreeSet::new();
    for step in steps {
        for &prerequisite in &step.requires {
            if !seen.contains(&prerequisite) {
                return Err(Error::MissingPrerequisite {
                    id: step.id,
                    prerequisite,
                });
            }
        }
        if !seen.insert(step.id) {
            return Err(Error::DuplicateId(step.id));
        }
    }
    Ok(())
}

// Edges only point backwards, so one forward pass removes every dependent.
fn without<T: Clone>(steps: &[Step<T>], group: std::ops::Range<usize>) -> Vec<Step<T>> {
    let mut removed = BTreeSet::new();
    let mut kept = Vec::with_capacity(steps.len() - group.len());
    for (index, step) in steps.iter().enumerate() {
        if group.contains(&index) || step.requires.iter().any(|id| removed.contains(id)) {
            removed.insert(step.id);
        } else {
            kept.push(step.clone());
        }
    }
    kept
}

/// Try deleting contiguous groups, then individual steps. Keep survivors
/// in order with their original IDs, arguments and prerequisites. Return
/// the last confirmed failure on interruption or replay mismatch. A local
/// minimum need not be globally minimal.
///
/// `Err` describes why the original could not be confirmed. `Ok` always
/// contains a counterexample. Check [`Report::stop`] to distinguish a
/// completed search from a budget limit, incomplete evaluation or replay error.
///
/// `fresh` must construct independent state for **each** evaluation and
/// replay. `evaluate` must recheck domain rules, including any constraints
/// on empty inputs. `replay` must bind the exact candidate, consume the
/// entire recording, compare all relevant observations and return the
/// reproduced failure kind. A changed failure kind also fails replay.
///
/// Only run trusted, deterministic callbacks that return. The bound is
/// one original evaluation, up to `max_attempts` additional evaluations
/// and at most one strict replay per evaluation. Zero attempts still
/// checks the original. Bound each callback's own work separately.
pub fn minimize<T: Clone, K: Eq, R, S>(
    steps: &[Step<T>],
    expected: K,
    max_attempts: usize,
    fresh: impl Fn() -> S,
    evaluate: impl Fn(S, &[Step<T>]) -> Outcome<K, R>,
    replay: impl Fn(S, &[Step<T>], &R) -> Result<K, String>,
) -> Result<Report<T, R>, Error<K>> {
    validate(steps)?;
    let check = |steps: &[Step<T>], recording: &R| {
        if replay(fresh(), steps, recording)? == expected {
            Ok(())
        } else {
            Err("different failure on replay".into())
        }
    };
    let recording = match evaluate(fresh(), steps) {
        Outcome::Passed => return Err(Error::Passed),
        Outcome::Rejected => return Err(Error::Rejected),
        Outcome::Incomplete(reason) => return Err(Error::Incomplete(reason)),
        Outcome::Failed { kind, recording } => {
            if kind != expected {
                return Err(Error::DifferentFailure(kind));
            }
            check(steps, &recording).map_err(Error::ReplayFailed)?;
            recording
        }
    };
    let mut report = Report {
        original_len: steps.len(),
        reduced: steps.to_vec(),
        recording,
        attempts: 0,
        accepted: 0,
        passed: 0,
        rejected: 0,
        other_failures: 0,
        replays: 1,
        stop: Stop::LocalMinimum,
    };
    let mut width = steps.len().div_ceil(2);
    'search: while width > 0 {
        let len = report.reduced_len();
        for start in (0..len).step_by(width) {
            let end = (start + width).min(len);
            // Leave a lone tail element for the individual deletion pass.
            if width > 1 && end - start == 1 {
                break;
            }
            if report.attempts == max_attempts {
                report.stop = Stop::AttemptLimit;
                break 'search;
            }
            report.attempts += 1;
            let candidate = without(&report.reduced, start..end);
            match evaluate(fresh(), &candidate) {
                Outcome::Passed => report.passed += 1,
                Outcome::Rejected => report.rejected += 1,
                Outcome::Incomplete(reason) => {
                    report.stop = Stop::Incomplete(reason);
                    break 'search;
                }
                Outcome::Failed { kind, .. } if kind != expected => report.other_failures += 1,
                Outcome::Failed { recording, .. } => {
                    report.replays += 1;
                    if let Err(reason) = check(&candidate, &recording) {
                        report.stop = Stop::ReplayFailed(reason);
                        break 'search;
                    }
                    report.reduced = candidate;
                    report.recording = recording;
                    report.accepted += 1;
                    // A previously essential operation can now be redundant.
                    width = width.min(report.reduced_len().div_ceil(2));
                    continue 'search;
                }
            }
        }
        if width == 1 {
            break;
        }
        width = width.div_ceil(2);
    }
    Ok(report)
}
