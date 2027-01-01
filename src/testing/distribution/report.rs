use super::{Counter, Distribution, Error, Mode, Unit};
use serde::Serialize;
use std::fmt::Write;

/// Only [`Passed`](Self::Passed) accepts the distribution.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// The planned observations completed and all requirements were met.
    Passed,
    /// An observed count or an exact or descriptive fraction was too low.
    Unmet,
    /// Generation ran short or an IID lower bound did not reach the target.
    /// A low bound alone does not disprove the target population rate.
    Insufficient,
    /// No samples, no labels or a required unit without samples.
    Empty,
    /// An interruption, failure or error prevented a complete run.
    Incomplete,
}

impl Status {
    /// The same spelling as in JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Passed => "passed",
            Self::Unmet => "unmet",
            Self::Insufficient => "insufficient",
            Self::Empty => "empty",
            Self::Incomplete => "incomplete",
        }
    }
}

/// Advisory input generator diagnostics. Neither changes the denominator
/// or relaxes a threshold. Inspect the attempt counts even for passed runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Diagnostic {
    /// At least one rejection and at least as many rejections as admissions.
    HighFiltering,
    /// At least one skipped repeat and at least as many repeats as admissions.
    HighDuplication,
}

/// Simultaneous lower bounds for `m` rate requirements on `n` IID draws.
/// By Hoeffding and the union bound the chance that any bound exceeds its
/// true probability is at most `m * exp(-2 * radius^2 / n)`. Use
/// `ln(20m) <= 3 + 0.7 * ceil(log2(m))` and round the radius up to a
/// whole count. Specifically, `radius = ceil(sqrt(n * (30 + 7k) / 20))`
/// where `k = ceil(log2(m))`. Compare `max(0, count - radius) / n` with
/// each minimum fraction using integer cross products.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Confidence {
    /// `hoeffding_bonferroni`.
    pub method: &'static str,
    /// Family error as a numerator and denominator, fixed at 1/20.
    pub family_error: (u64, u64),
    /// Predeclared rate checks, including labels with zero occurrences.
    pub comparisons: usize,
    /// Subtract this many hits, flooring at zero, before dividing by `n`.
    pub radius: u64,
}

impl Confidence {
    fn new(samples: u64, comparisons: usize) -> Self {
        // Both arguments are positive. At most 256 comparisons, so the
        // product fits in u128 and its square root fits in u64.
        let k = comparisons.next_power_of_two().ilog2();
        let scaled = u128::from(samples) * u128::from(30 + 7 * k);
        // ceil(sqrt(scaled / 20)) with no floating point operations.
        let radius = ((scaled - 1) / 20).isqrt() as u64 + 1;
        Self {
            method: "hoeffding_bonferroni",
            family_error: (1, 20),
            comparisons,
            radius,
        }
    }
}

/// Observations and applicable requirements for one label. The exact
/// observed fraction is `count / total` when the denominator is nonzero.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Row {
    pub unit: Unit,
    pub label: String,
    pub count: u64,
    pub total: u64,
    /// Exact `(count, total)`, absent for an empty denominator.
    pub fraction: Option<(u64, u64)>,
    pub min_count: u64,
    pub min_fraction: Option<(u64, u64)>,
    /// Numerator and denominator, only for planned IID rate checks on a
    /// complete sample. Counts and descriptive labels have no bound.
    pub lower_bound: Option<(u64, u64)>,
    pub status: Status,
}

impl Row {
    fn evaluate(
        unit: Unit,
        label: String,
        counter: Counter,
        total: u64,
        confidence: Option<Confidence>,
        stop: Option<Status>,
    ) -> Self {
        let Counter {
            count,
            min_count,
            min_fraction,
            ..
        } = counter;
        let lower_bound = confidence
            .filter(|_| min_fraction.is_some())
            .map(|c| (count.saturating_sub(c.radius), total));
        let hits = lower_bound.map_or(count, |(lower, _)| lower);
        let status = if let Some(status) = stop {
            status
        } else if count < min_count {
            Status::Unmet
        } else if let Some((n, d)) = min_fraction
            && u128::from(hits) * u128::from(d) < u128::from(total) * u128::from(n)
        {
            if lower_bound.is_some() {
                Status::Insufficient
            } else {
                Status::Unmet
            }
        } else {
            Status::Passed
        };
        Self {
            unit,
            label,
            count,
            total,
            fraction: (total > 0).then_some((count, total)),
            min_count,
            min_fraction,
            lower_bound,
            status,
        }
    }
}

/// A distribution over one experiment. Serialize directly with Serde or
/// use [`Self::json`]. Check [`Self::passed`] separately from model assertions.
#[must_use]
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Report {
    pub status: Status,
    /// Enough observations were collected without interruption. Even then
    /// a threshold can be unmet or the statistical evidence insufficient.
    pub complete: bool,
    /// A partial enumeration is reported as observed.
    #[serde(flatten)]
    pub mode: Mode,
    /// Input draws. Path starts and probes outside generation are separate.
    pub attempts: u64,
    pub filtered: u64,
    pub duplicates: u64,
    /// Denominators include samples with no labels.
    pub inputs: u64,
    pub paths: u64,
    /// Ordered by unit (inputs first), then label.
    pub labels: Vec<Row>,
    pub diagnostics: Vec<Diagnostic>,
    /// Present only when statistical lower bounds were calculated.
    pub confidence: Option<Confidence>,
}

impl Distribution {
    pub(super) fn report(
        self,
        attempts: u64,
        filtered: u64,
        duplicates: u64,
        mut stop: Option<Status>,
    ) -> Result<Report, Error> {
        if let Some(error) = self.error {
            return Err(error);
        }
        let Self {
            mut mode,
            inputs,
            paths,
            counters,
            ..
        } = self;
        let accounted = inputs
            .checked_add(filtered)
            .and_then(|n| n.checked_add(duplicates))
            .ok_or(Error::Overflow)?;
        if accounted > attempts || stop.is_none() && accounted != attempts {
            return Err(Error::InconsistentTotals);
        }
        let admitted = attempts - filtered - duplicates;
        let mut diagnostics = Vec::new();
        if filtered > 0 && filtered >= admitted {
            diagnostics.push(Diagnostic::HighFiltering);
        }
        if duplicates > 0 && duplicates >= admitted {
            diagnostics.push(Diagnostic::HighDuplication);
        }
        let total = |unit| match unit {
            Unit::Input => inputs,
            Unit::Path => paths,
        };
        if stop.is_none() {
            if counters.is_empty() || counters.keys().any(|&(unit, _)| total(unit) == 0) {
                stop = Some(Status::Empty);
            } else if let Mode::Iid { unit, samples } = mode
                && total(unit) < samples
            {
                stop = Some(Status::Insufficient);
            }
        }
        let complete = stop.is_none();
        if !complete && mode == Mode::Exhaustive {
            mode = Mode::Observed;
        }
        let comparisons = counters
            .values()
            .filter(|c| c.min_fraction.is_some())
            .count();
        let confidence = match mode {
            Mode::Iid { samples, .. } if complete && comparisons > 0 => {
                Some(Confidence::new(samples, comparisons))
            }
            _ => None,
        };
        let mut status = stop.unwrap_or(Status::Passed);
        let mut labels = Vec::with_capacity(counters.len());
        for ((unit, label), counter) in counters {
            let row = Row::evaluate(unit, label, counter, total(unit), confidence, stop);
            // A missed count is definite even if another rate is inconclusive.
            if status == Status::Passed || row.status == Status::Unmet {
                status = row.status;
            }
            labels.push(row);
        }
        Ok(Report {
            status,
            complete,
            mode,
            attempts,
            filtered,
            duplicates,
            inputs,
            paths,
            labels,
            diagnostics,
            confidence,
        })
    }
}

impl Unit {
    fn name(self) -> &'static str {
        match self {
            Self::Input => "input",
            Self::Path => "path",
        }
    }
}

impl Report {
    /// True only for a complete, nonempty, accepted distribution.
    pub fn passed(&self) -> bool {
        self.complete && self.status == Status::Passed
    }

    /// Same fields as [`Serialize`]. Fractions are pairs of unsigned integers.
    pub fn json(&self) -> serde_json::Value {
        serde_json::json!(self)
    }

    /// Human-readable counts, exact ratios, diagnostics and acceptance checks.
    pub fn text(&self) -> String {
        let mode = match self.mode {
            Mode::Observed => "observed",
            Mode::Exhaustive => "exhaustive",
            Mode::Iid { .. } => "iid",
        };
        let mut out = format!(
            "distribution={} mode={mode} complete={} inputs={} paths={} attempts={} filtered={} duplicates={}\n",
            self.status.as_str(),
            self.complete,
            self.inputs,
            self.paths,
            self.attempts,
            self.filtered,
            self.duplicates,
        );
        if let Mode::Iid { unit, samples } = self.mode {
            let _ = writeln!(out, "assumption=iid unit={} samples={samples}", unit.name());
        }
        if let Some(c) = self.confidence {
            let _ = writeln!(
                out,
                "method={} comparisons={} family_error=1/20 radius={}",
                c.method, c.comparisons, c.radius
            );
        }
        for diagnostic in &self.diagnostics {
            out.push_str(match diagnostic {
                Diagnostic::HighFiltering => "warning=high_filtering\n",
                Diagnostic::HighDuplication => "warning=high_duplication\n",
            });
        }
        for row in &self.labels {
            let _ = write!(
                out,
                "{} {} count={} total={}",
                row.unit.name(),
                row.label,
                row.count,
                row.total
            );
            if let Some((n, d)) = row.fraction {
                let _ = write!(out, " fraction={n}/{d}");
            }
            if row.min_count > 0 {
                let _ = write!(out, " min_count={}", row.min_count);
            }
            if let Some((n, d)) = row.min_fraction {
                let _ = write!(out, " min_fraction={n}/{d}");
            }
            if let Some((n, d)) = row.lower_bound {
                let _ = write!(out, " lower_bound={n}/{d}");
            }
            let _ = writeln!(out, " status={}", row.status.as_str());
        }
        out
    }
}
