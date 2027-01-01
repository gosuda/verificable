//! Search generated inputs for a large score while checking a property.
//!
//! Use [`Mode::Ordinary`] as a baseline and [`Mode::Targeted`] to try changes
//! to the best passing input. Both start with up to six boundary draws from
//! [`Cases::generate`](super::cases::Cases::generate). After these probes,
//! targeted search alternates proposals with fresh draws when a passing
//! input has choices to vary. The ordinary draws keep their own position
//! in the same seeded stream, even after rejects and duplicates.
//!
//! A score can describe how close a queue is to capacity, for example.
//! Use a separate invariant to decide whether work went missing.
//!
//! ```
//! use verificable::testing::search::{self, Config, Feedback, Mode, Status};
//!
//! let config = Config { seed: 42, mode: Mode::Targeted, cases: 32, attempts: 128, shrink: 64 };
//! let report = search::run(
//!     config,
//!     |g| (g.number(100), g.number(100)),
//!     |&(queued, done)| done <= queued,
//!     |&(queued, done)| {
//!         let pending = queued - done;
//!         Feedback {
//!             score: i128::from(pending),
//!             result: pending,
//!             check: if pending + done == queued { Ok(()) } else { Err("lost work") },
//!         }
//!     },
//! );
//! assert_eq!(report.status, Status::Sampled);
//! assert_eq!(report.best().unwrap().input, (100, 0));
//! ```
//!
//! [`Report::best`] returns the passing input with the largest observed score.
//! Search can miss a higher score or a failure. It cannot establish a
//! maximum, a probability or a proof. Inspect [`Report::status`] even if
//! there is a best input. An empty or incomplete search never passes.
//! See `cargo run --locked --example targeted` for a broken queue, its
//! control and commands to replay individual samples.
//!
//! Use trusted, deterministic callbacks. Start from fresh state on each
//! evaluation and put every relevant observation in [`Feedback::result`].
//! A repeat can expose drift visible to these checks. It cannot isolate
//! side effects, interrupt a callback or detect changes hidden by equality.

pub(super) mod guide;
mod replay;

use super::{cases::Generator, harness::choices};
use guide::Guide;
use replay::{Attempt, Property};
pub use replay::{Phase, ReplayError, Sample};

/// Candidate selection. Both modes collect scores and check failures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    /// Use only the ordinary generator.
    Ordinary,
    /// Also vary one choice at a time, from extremes to nearby values.
    Targeted,
}

/// Fixed limits for one run. Use the same seed and budgets to compare modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    pub seed: u64,
    pub mode: Mode,
    /// Number of distinct admitted inputs requested.
    pub cases: usize,
    /// Hard limit on draws, including rejected and duplicate candidates.
    /// A sampled run can spend at most `attempts - cases` on these together.
    pub attempts: usize,
    /// Separate limit on attempts to simplify a confirmed failure.
    pub shrink: usize,
}

/// What one input did. Use a stable kind `K` for each distinct violation.
/// Input-dependent details belong in `result`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Feedback<R, K = ()> {
    /// Higher is more interesting. A high score alone never fails a test.
    pub score: i128,
    /// Observations to compare exactly when replaying this input.
    pub result: R,
    /// The invariant check. `Err(kind)` stops search independently of the score.
    pub check: Result<(), K>,
}

impl<R> Feedback<R> {
    /// Collect scores without checking a failure condition.
    pub fn score(score: i128, result: R) -> Self {
        Self {
            score,
            result,
            check: Ok(()),
        }
    }
}

/// Why the search stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// The requested number of distinct inputs ran and repeated successfully.
    Sampled,
    /// The first failure repeated with the same kind, score and result.
    Failed,
    /// The number of cases or attempts was zero.
    Empty,
    /// The attempt limit left too few distinct admitted inputs.
    Exhausted,
    /// A repeated draw, admission decision or observation changed.
    Unstable(ReplayError),
    /// A callback unwound. Use an explicit failure kind for violations.
    Panicked(Phase),
}

/// Confirmed samples in order of discovery. A failing sample is always last.
/// A reduction is kept separately so it cannot replace the original input.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Report<C, R, K = ()> {
    pub config: Config,
    pub status: Status,
    /// Draws started, excluding simplification and confirmation runs.
    pub attempts: usize,
    /// Attempts using a proposal. The rest were ordinary draws.
    pub targeted: usize,
    /// Attempts refused by the precondition.
    pub rejected: usize,
    /// Admitted attempts equal to an earlier input, even on a different tape.
    pub duplicates: usize,
    /// Distinct admitted inputs, including a confirmed failure if present.
    pub samples: Vec<Sample<C, R, K>>,
    /// Additional candidates tried, including rejected simplifications.
    pub shrink_attempts: usize,
    /// Another simplification was available when the limit was reached.
    pub shrink_limited: bool,
    /// Last confirmed, strictly simpler example of the same failure kind.
    pub shrunk: Option<Sample<C, R, K>>,
}

impl<C, R, K> Report<C, R, K> {
    /// Passing sample with the highest score, keeping the first in a tie.
    pub fn best(&self) -> Option<&Sample<C, R, K>> {
        self.samples
            .iter()
            .rev()
            .filter(|s| s.feedback.check.is_ok())
            .max_by_key(|s| s.feedback.score)
    }

    /// Original confirmed counterexample, including after a shrink error.
    pub fn failure(&self) -> Option<&Sample<C, R, K>> {
        self.samples.last().filter(|s| s.feedback.check.is_err())
    }
}

/// Generate, filter and score inputs. Every attempted draw and admission
/// decision is repeated from its actual choices. During search, only fresh
/// admitted inputs run `evaluate`, once for discovery and once for confirmation.
/// Simplification can revisit earlier inputs and also runs each check twice.
/// An unwind or disagreement stops the run, including during simplification.
///
/// Keep the callbacks, budgets, seed and library version fixed to repeat the
/// search. For a single input use [`Sample::replay`]. Changing an earlier
/// draw may change later bounds. Proposals use the generator's actual bounds
/// and zero for missing choices. The report keeps all confirmed samples in
/// memory. Duplicate detection scans these samples using input equality.
///
/// Shrinking starts at the first confirmed failure. Each replacement must
/// satisfy `requires`, have a shorter or lexicographically smaller choice
/// sequence, change the input and repeat the original failure kind. A new
/// input may have a different score and result, both of which must match
/// its own replay. No global minimum is implied.
pub fn run<C: Eq, R: Eq, K: Eq>(
    config: Config,
    generate: impl Fn(&mut Generator) -> C,
    requires: impl Fn(&C) -> bool,
    evaluate: impl Fn(&C) -> Feedback<R, K>,
) -> Report<C, R, K> {
    let property = Property {
        generate: &generate,
        requires: &requires,
        evaluate: &evaluate,
    };
    let mut report = Report {
        config,
        status: Status::Empty,
        attempts: 0,
        targeted: 0,
        rejected: 0,
        duplicates: 0,
        samples: Vec::new(),
        shrink_attempts: 0,
        shrink_limited: false,
        shrunk: None,
    };
    if config.cases > 0 && config.attempts > 0 {
        report.status = report
            .explore(&property)
            .unwrap_or_else(|error| match error {
                ReplayError::Panicked(phase) => Status::Panicked(phase),
                changed => Status::Unstable(changed),
            });
    }
    report
}

impl<C: Eq, R: Eq, K: Eq> Report<C, R, K> {
    fn explore(&mut self, property: &Property<'_, C, R, K>) -> Result<Status, ReplayError> {
        let mut rng = choices::Rng::new(self.config.seed);
        let mut guide = Guide::default();
        while self.attempts < self.config.attempts {
            let ordinary = self.attempts - self.targeted;
            let proposal = if self.config.mode == Mode::Targeted && ordinary >= 6 {
                guide.propose()
            } else {
                None
            };
            self.attempts += 1;
            let targeted = proposal.is_some();
            let generator = match proposal {
                Some(words) => {
                    self.targeted += 1;
                    Generator::replay(&words)
                }
                None => Generator::new(ordinary, rng.next()),
            };
            let duplicate = |input: &C, _: &[u64]| self.samples.iter().any(|s| s.input == *input);
            let sample = match property.attempt(generator, targeted, duplicate)? {
                Attempt::Rejected => {
                    self.rejected += 1;
                    continue;
                }
                Attempt::Skipped => {
                    self.duplicates += 1;
                    continue;
                }
                Attempt::Checked(sample) => sample,
            };
            let passed = sample.feedback.check.is_ok();
            if self.config.mode == Mode::Targeted {
                guide.observe(&sample.words, sample.feedback.score, passed);
            }
            self.samples.push(sample);
            if !passed {
                self.shrink(property)?;
                return Ok(Status::Failed);
            }
            if self.samples.len() == self.config.cases {
                return Ok(Status::Sampled);
            }
        }
        Ok(Status::Exhausted)
    }

    fn shrink(&mut self, property: &Property<'_, C, R, K>) -> Result<(), ReplayError> {
        let first = self.samples.last().expect("confirmed failure");
        loop {
            let current = self.shrunk.as_ref().unwrap_or(first);
            let mut improved = None;
            for words in choices::simpler(&current.words) {
                if self.shrink_attempts == self.config.shrink {
                    self.shrink_limited = true;
                    return Ok(());
                }
                self.shrink_attempts += 1;
                let skip = |input: &C, used: &[u64]| {
                    *input == current.input
                        || (used.len(), used) >= (current.words.len(), current.words.as_slice())
                };
                if let Attempt::Checked(sample) =
                    property.attempt(Generator::replay(&words), first.targeted, skip)?
                    && sample.feedback.check == first.feedback.check
                {
                    improved = Some(sample);
                    break;
                }
            }
            let Some(sample) = improved else {
                return Ok(());
            };
            self.shrunk = Some(sample);
        }
    }
}
