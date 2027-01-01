//! How often did a test actually exercise each condition?
//!
//! Give each admitted input or finished path zero or more labels. Each
//! distinct label counts once per sample. Labels may overlap, so their
//! fractions need not sum to one. An unlabeled sample still contributes
//! to the denominator. Input and path counts are always separate.
//!
//! # Property tests
//!
//! [`classify`] visits the inputs of a prepared [`Batch`]. Even with a
//! random seed, the generator can favor boundaries, follow a precondition
//! or skip repeated inputs. These counts describe only the batch.
//!
//! ```
//! use verificable::testing::{cases::Cases, distribution::{classify, Requirement}};
//!
//! let batch = Cases::any::<u64>().seed(42).prepare();
//! let report = classify(&batch, &[Requirement::input("zero", 1)], |&x| {
//!     [if x == 0 { "zero" } else { "positive" }]
//! })?;
//! assert!(report.passed());
//! assert_eq!(report.inputs, 32);
//! # Ok::<(), verificable::testing::distribution::Error>(())
//! ```
//!
//! # Schedules
//!
//! In a [`Batch::run`] executor call [`Distribution::observe`] once per
//! input and once per finished path. Use [`Distribution::finish_search`]
//! to check the counters and the outcome against the executor's report.
//! Repeated sampled schedules count as separate observations. Replaying
//! or shrinking a counterexample contributes nothing. Run
//! `cargo run --locked --example distribution` for a refund that commits
//! before its reply is lost.
//!
//! ```
//! use verificable::testing::distribution::{Distribution, Mode, Phase, Requirement, Unit};
//!
//! let mut d = Distribution::new(Mode::Observed, &[
//!     Requirement::input("refund", 1),
//!     Requirement::path("retry", 1).fraction(1, 2),
//! ])?;
//! d.observe(Unit::Input, Phase::Explore, ["refund"]);
//! d.observe(Unit::Path, Phase::Explore, ["lost", "retry", "retry"]);
//! d.observe(Unit::Path, Phase::Explore, ["delivered"]);
//! d.observe(Unit::Path, Phase::Replay, ["retry"]);
//! let report = d.finish(true)?;
//! assert!(report.passed());
//! assert_eq!((report.inputs, report.paths), (1, 2));
//! # Ok::<(), verificable::testing::distribution::Error>(())
//! ```
//!
//! # Reading the result
//!
//! Check [`Report::passed`]. A completed run can still miss a count or a
//! fraction. A prefix, failed search, missing sample unit or empty report
//! cannot pass. Counts always apply to the observed samples. [`Mode`]
//! describes when a rate can have a statistical interpretation. No result
//! proves a property of the system under test.
//!
//! A [`Diagnostic::HighFiltering`] warning suggests drawing inputs closer to
//! the precondition. For [`Diagnostic::HighDuplication`], check whether the
//! generator can produce enough different values. Both warnings leave the
//! original acceptance checks in force.

mod report;
#[cfg(test)]
mod tests;

pub use report::{Confidence, Diagnostic, Report, Row, Status};

use super::cases::{self, Batch};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

/// Maximum distinct (unit, label) pairs, including unmet requirements.
pub const MAX_LABELS: usize = 256;
/// Maximum bytes per label.
pub const MAX_LABEL_BYTES: usize = 64;
/// Maximum labels presented in one sample, including repeats.
pub const MAX_TAGS_PER_SAMPLE: usize = 4096;

/// One denominator. A path count cannot satisfy an input requirement.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Unit {
    /// One admitted input.
    Input,
    /// One finished execution of a schedule for an admitted input.
    Path,
}

/// Identify the source at the point of observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// The original execution, including a path that exposed a violation.
    Explore,
    /// Repeating an execution or confirming a failure. Ignored.
    Replay,
    /// Trying or confirming a simplification. Ignored.
    Shrink,
}

/// Choose before drawing any samples. The caller supplies the design and
/// is responsible for its assumptions.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum Mode {
    /// Fixed inputs, guided generation, the default biased generator, and
    /// systematic or seeded schedule samples. Compare observed fractions.
    Observed,
    /// Enumerate every member of the intended finite domain exactly once.
    /// Compare exact fractions on the admitted domain. Exploring all orders
    /// of a few inputs alone does not establish input exhaustiveness.
    Exhaustive,
    /// Independent, identically distributed random draws with replacement.
    /// The caller supplies the draws. This module cannot verify independence.
    /// Fix the distribution, label predicates, requirements and sample size
    /// in advance. Count every draw, including repeated values. No filtering,
    /// deduplication, adaptive search, peeking or stopping early. Paths from
    /// a common input usually depend on each other. Choose one unit only.
    ///
    /// Rate checks use simultaneous one-sided Hoeffding lower bounds with
    /// Bonferroni correction at 5% family error. Labels on the same draw can
    /// be dependent. Only predeclared rate checks receive bounds. A second
    /// experiment starts a new family. See [`Confidence`] for the rounding rule.
    Iid {
        /// Unit of each independent draw.
        unit: Unit,
        /// Positive number of draws fixed in advance.
        samples: u64,
    },
}

/// Both limits are inclusive. One requirement per (unit, label) pair.
/// A rate alone uses a count of zero.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Requirement {
    pub unit: Unit,
    pub label: String,
    /// Minimum number of samples bearing this label.
    pub min_count: u64,
    /// Exact numerator and denominator with `0 < numerator <= denominator`.
    pub min_fraction: Option<(u64, u64)>,
}

impl Requirement {
    /// Require at least `min_count` inputs.
    pub fn input(label: impl Into<String>, min_count: u64) -> Self {
        Self {
            unit: Unit::Input,
            label: label.into(),
            min_count,
            min_fraction: None,
        }
    }

    /// Require at least `min_count` paths.
    pub fn path(label: impl Into<String>, min_count: u64) -> Self {
        Self {
            unit: Unit::Path,
            ..Self::input(label, min_count)
        }
    }

    /// Also require a minimum fraction, replacing any previous fraction.
    #[must_use]
    pub fn fraction(mut self, numerator: u64, denominator: u64) -> Self {
        self.min_fraction = Some((numerator, denominator));
        self
    }

    /// Check the name and thresholds. [`Distribution::new`] also checks
    /// the complete set of requirements.
    pub fn validate(&self) -> Result<(), Error> {
        validate_label(&self.label)?;
        match self.min_fraction {
            Some((n, d)) if n > 0 && n <= d => Ok(()),
            None if self.min_count > 0 => Ok(()),
            _ => Err(Error::InvalidThreshold),
        }
    }
}

/// Accept 1 to [`MAX_LABEL_BYTES`] ASCII letters, digits, underscores,
/// periods or hyphens. Names are case sensitive.
pub fn validate_label(label: &str) -> Result<(), Error> {
    if label.is_empty()
        || label.len() > MAX_LABEL_BYTES
        || !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"_.-".contains(&b))
    {
        return Err(Error::InvalidLabel);
    }
    Ok(())
}

/// Invalid configuration or inconsistent evidence. A valid run that misses
/// a threshold returns a [`Report`] instead.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[non_exhaustive]
pub enum Error {
    #[error(
        "a label needs 1 to {MAX_LABEL_BYTES} ASCII letters, digits, underscores, periods or hyphens"
    )]
    InvalidLabel,
    #[error("require a positive count or a fraction in (0, 1]")]
    InvalidThreshold,
    #[error("duplicate requirement for the same unit and label")]
    DuplicateRequirement,
    #[error("duplicate label in input summary")]
    DuplicateLabel,
    #[error("more than {MAX_LABELS} label and unit pairs")]
    TooManyLabels,
    #[error("more than {MAX_TAGS_PER_SAMPLE} labels on one sample")]
    TooManyTags,
    #[error("inconsistent sample counts")]
    InconsistentTotals,
    #[error("the label iterator did not finish")]
    InterruptedObservation,
    #[error("sample counter overflow")]
    Overflow,
    #[error("unit does not match the sample design")]
    WrongUnit,
    #[error("an IID sample needs a fixed positive size and cannot exceed it")]
    InvalidSampleSize,
    #[error("a prepared batch requires observed mode")]
    BatchMode,
}

#[derive(Debug, Default)]
struct Counter {
    min_count: u64,
    min_fraction: Option<(u64, u64)>,
    count: u64,
    // Sample indices start at one within each unit. A second tag at the
    // same index leaves the counter unchanged.
    last: u64,
}

/// Bounded counters for a single exploration. No input values, paths or
/// per-sample sets are retained.
#[must_use]
#[derive(Debug)]
pub struct Distribution {
    mode: Mode,
    inputs: u64,
    paths: u64,
    counters: BTreeMap<(Unit, String), Counter>,
    error: Option<Error>,
}

impl Distribution {
    /// Declare the design and all thresholds before observation. An empty
    /// requirements slice collects descriptive counts only.
    pub fn new(mode: Mode, requirements: &[Requirement]) -> Result<Self, Error> {
        if matches!(mode, Mode::Iid { samples: 0, .. }) {
            return Err(Error::InvalidSampleSize);
        }
        if requirements.len() > MAX_LABELS {
            return Err(Error::TooManyLabels);
        }
        let mut d = Self {
            mode,
            inputs: 0,
            paths: 0,
            counters: BTreeMap::new(),
            error: None,
        };
        for r in requirements {
            r.validate()?;
            d.check_unit(r.unit)?;
            let counter = d.counter(r.unit, &r.label)?;
            if counter.min_count > 0 || counter.min_fraction.is_some() {
                return Err(Error::DuplicateRequirement);
            }
            counter.min_count = r.min_count;
            counter.min_fraction = r.min_fraction;
        }
        Ok(d)
    }

    fn check_unit(&self, unit: Unit) -> Result<(), Error> {
        if let Mode::Iid { unit: expected, .. } = self.mode
            && unit != expected
        {
            return Err(Error::WrongUnit);
        }
        Ok(())
    }

    fn counter(&mut self, unit: Unit, label: &str) -> Result<&mut Counter, Error> {
        validate_label(label)?;
        let full = self.counters.len() == MAX_LABELS;
        match self.counters.entry((unit, label.into())) {
            Entry::Vacant(_) if full => Err(Error::TooManyLabels),
            entry => Ok(entry.or_default()),
        }
    }

    /// Supply all labels for one sample in a single call. Include calls with
    /// no labels. Omit rejected inputs, skipped duplicates and interrupted
    /// paths. Only [`Phase::Explore`] consumes the iterator. The first error
    /// is retained for [`Self::finish`] or [`Self::finish_search`], so a
    /// scheduler visitor can return `()` without losing an error.
    pub fn observe(
        &mut self,
        unit: Unit,
        phase: Phase,
        labels: impl IntoIterator<Item = impl AsRef<str>>,
    ) {
        if phase == Phase::Explore && self.error.is_none() {
            // An executor may catch an unwind from a user label iterator.
            // Never turn its half-recorded sample into a successful report.
            self.error = Some(Error::InterruptedObservation);
            self.error = self.record(unit, labels).err();
        }
    }

    fn record(
        &mut self,
        unit: Unit,
        labels: impl IntoIterator<Item = impl AsRef<str>>,
    ) -> Result<(), Error> {
        self.check_unit(unit)?;
        let total = match unit {
            Unit::Input => &mut self.inputs,
            Unit::Path => &mut self.paths,
        };
        let index = total.checked_add(1).ok_or(Error::Overflow)?;
        if let Mode::Iid { samples, .. } = self.mode
            && index > samples
        {
            return Err(Error::InvalidSampleSize);
        }
        *total = index;
        for (i, label) in labels.into_iter().enumerate() {
            if i >= MAX_TAGS_PER_SAMPLE {
                return Err(Error::TooManyTags);
            }
            let counter = self.counter(unit, label.as_ref())?;
            if counter.last != index {
                counter.count = counter.count.checked_add(1).ok_or(Error::Overflow)?;
                counter.last = index;
            }
        }
        Ok(())
    }

    /// Finish a manual run with no skipped input draws. Pass `true` only
    /// for a successfully completed plan. A short IID sample never passes.
    pub fn finish(self, complete: bool) -> Result<Report, Error> {
        let attempts = self.inputs;
        self.report(attempts, 0, 0, (!complete).then_some(Status::Incomplete))
    }

    /// Finish observations from [`Batch::run`]. Only observed mode applies.
    /// For a successful search the input and path counters must agree
    /// exactly with the executor. A failed, exhausted or interrupted
    /// search cannot pass, even if its prefix met every threshold.
    pub fn finish_search<F>(self, run: &cases::Report<F>) -> Result<Report, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        if self.mode != Mode::Observed {
            return Err(Error::BatchMode);
        }
        let stop = match run.status {
            cases::Status::Passed | cases::Status::Sampled => None,
            cases::Status::Empty => Some(Status::Empty),
            cases::Status::Exhausted => Some(Status::Insufficient),
            cases::Status::Interrupted | cases::Status::Failed | cases::Status::Error => {
                Some(Status::Incomplete)
            }
        };
        if self.inputs > run.inputs as u64 || self.paths > run.paths as u64 {
            return Err(Error::InconsistentTotals);
        }
        if stop.is_none()
            && (run.inputs == 0
                || self.inputs != run.inputs as u64
                || self.paths != run.paths as u64
                || run.paths < run.inputs
                || run.samples > run.paths
                || run.interrupted
                || run.interruption.is_some()
                || run.exhausted
                || run.failures != 0
                || run.first_failure.is_some()
                || run.shrunk.is_some()
                || run.error.is_some())
        {
            return Err(Error::InconsistentTotals);
        }
        self.report(
            run.attempts as u64,
            run.rejected as u64,
            run.duplicates as u64,
            stop,
        )
    }
}

/// Classify every admitted input of a prepared batch, including repeated
/// entries in a fixed list. Boundary probes outside `attempts` are excluded.
/// This reports input generation only. Use [`Distribution::finish_search`]
/// to include the outcome and paths of a scheduled test.
pub fn classify<'a, C, I>(
    batch: &'a Batch<'_, C>,
    requirements: &[Requirement],
    mut labels: impl FnMut(&'a C) -> I,
) -> Result<Report, Error>
where
    I: IntoIterator,
    I::Item: AsRef<str>,
{
    let mut d = input_distribution(Mode::Observed, requirements)?;
    for input in batch.inputs() {
        d.record(Unit::Input, labels(input))?;
    }
    let stop = if batch.error.is_some() {
        Some(Status::Incomplete)
    } else if batch.exhausted {
        Some(Status::Insufficient)
    } else {
        None
    };
    d.report(
        batch.attempts as u64,
        batch.rejected as u64,
        batch.duplicates as u64,
        stop,
    )
}

fn input_distribution(mode: Mode, requirements: &[Requirement]) -> Result<Distribution, Error> {
    let d = Distribution::new(mode, requirements)?;
    if d.counters.keys().any(|&(unit, _)| unit != Unit::Input) {
        return Err(Error::WrongUnit);
    }
    Ok(d)
}

/// Aggregate evidence for one input-only experiment. Count each admitted
/// original input once per matching label. Exclude replay, shrinking and
/// probes outside the input attempts. Fields are validated by [`from_summary`].
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Summary {
    /// Admitted inputs, including those with no labels.
    pub inputs: u64,
    /// All input draws, including skipped and filtered candidates.
    pub attempts: u64,
    /// Candidates rejected by the precondition.
    pub filtered: u64,
    /// Repeated candidates discarded without testing.
    pub duplicates: u64,
    /// Each label and its input count, in any order. Zero counts are allowed.
    pub labels: Vec<(String, u64)>,
    /// The full plan finished successfully, including its input minimum.
    pub complete: bool,
    /// The full argument domain was enumerated.
    pub exhaustive: bool,
}

/// Check a summary without retaining individual inputs. In a complete
/// experiment `inputs + filtered + duplicates` must equal `attempts`.
/// An incomplete experiment can have additional unfinished attempts.
/// Repeated names, impossible counts and overflow are errors. A missing
/// required label counts as zero. The producer must attest to per-input
/// deduplication, phase, completion and exhaustiveness. Totals alone cannot
/// establish these facts or the independence required for an IID bound.
///
/// ```
/// use verificable::testing::distribution::{Requirement, Summary, from_summary};
///
/// let summary = Summary {
///     inputs: 4, attempts: 5, filtered: 1, duplicates: 0,
///     labels: vec![("retry".into(), 2)],
///     complete: true, exhaustive: false,
/// };
/// let report = from_summary(summary, &[Requirement::input("retry", 1).fraction(1, 2)])?;
/// assert!(report.passed());
/// assert_eq!(report.json()["labels"][0]["count"], 2);
/// # Ok::<(), verificable::testing::distribution::Error>(())
/// ```
pub fn from_summary(summary: Summary, requirements: &[Requirement]) -> Result<Report, Error> {
    if summary.labels.len() > MAX_LABELS {
        return Err(Error::TooManyLabels);
    }
    let mode = if summary.exhaustive {
        Mode::Exhaustive
    } else {
        Mode::Observed
    };
    let mut d = input_distribution(mode, requirements)?;
    d.inputs = summary.inputs;
    let mut names = BTreeSet::new();
    for (label, count) in &summary.labels {
        if *count > summary.inputs {
            return Err(Error::InconsistentTotals);
        }
        let counter = d.counter(Unit::Input, label)?;
        if !names.insert(label) {
            return Err(Error::DuplicateLabel);
        }
        counter.count = *count;
    }
    d.report(
        summary.attempts,
        summary.filtered,
        summary.duplicates,
        (!summary.complete).then_some(Status::Incomplete),
    )
}
