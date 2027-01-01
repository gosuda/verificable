//! Input conditions and search scores for a single synchronous property.
use super::MultipleReport;
use crate::{
    Error,
    testing::{
        MethodStatus, Status,
        distribution::{self, Requirement, Summary},
        generic,
        harness::choices,
    },
};
use serde::Deserialize;

/// Optional measurements for [`super::Tester::sample_with_objectives`].
/// Expressions refer to by-value Boolean or integer inputs up to 64 bits.
/// Use unsuffixed integers, comparisons, arithmetic, `!`, `&&` and `||`.
/// Arithmetic is checked in i128. An undefined measurement never passes.
#[derive(Clone, Debug, Default)]
pub struct Objectives {
    /// Label name and Boolean input expression. Multiple labels may match.
    pub labels: Vec<(String, String)>,
    /// Optional minimum counts or fractions for declared labels.
    pub requirements: Vec<Requirement>,
    /// Integer expression to maximize among admitted passing inputs.
    pub target: Option<String>,
}

/// The best passing sample in this run. No optimality claim is implied.
#[derive(Debug)]
pub struct Score {
    /// Score expression.
    pub expression: String,
    /// Proposals made after required input probes, including duplicates.
    pub proposals: u64,
    /// Inputs that passed and had a defined score.
    pub scored: u64,
    /// Passing inputs for which evaluation overflowed or divided by zero.
    pub undefined: u64,
    /// Highest score observed, paired with the first input that reached it.
    pub best: Option<(i128, String)>,
}

/// Counts accompany the final event of the original search only.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Measurements {
    inputs: u64,
    hits: Vec<u64>,
    undefined: u64,
    proposals: u64,
    passing: u64,
    scored: u64,
    best: Option<(String, String)>,
}

fn invalid() -> Error {
    Error::Evidence("incomplete or inconsistent input measurements".into())
}

impl Objectives {
    pub(super) fn attach(
        &self,
        result: &mut MultipleReport,
        data: Option<Measurements>,
    ) -> Result<(), Error> {
        if self.target.is_none() && self.labels.is_empty() {
            return data.is_none().then_some(()).ok_or_else(invalid);
        }
        let data = data.ok_or_else(invalid)?;
        let target = &mut result.report.targets[0];
        let run = &mut target.methods[0];
        let passed = target.status == Status::Tested;
        if data.hits.len() != self.labels.len()
            || data.inputs != run.inputs
            || data.undefined > data.inputs
            || data.proposals > run.attempts
            || data.passing > data.inputs
            || data.scored > data.passing
            || data.best.is_some() != (data.scored != 0)
            || (run.exhaustive && data.proposals != 0)
            || (self.labels.is_empty() && data.undefined != 0)
            || (self.target.is_none() && (data.proposals != 0 || data.passing != 0))
            || (passed && self.target.is_some() && data.passing != data.inputs)
        {
            return Err(invalid());
        }
        let mut reason = None;
        if !self.labels.is_empty() {
            let labels = self
                .labels
                .iter()
                .map(|(label, _)| label.clone())
                .zip(data.hits)
                .collect();
            let report = distribution::from_summary(
                Summary {
                    labels,
                    inputs: run.inputs,
                    attempts: run.attempts,
                    filtered: run.filtered,
                    duplicates: run.duplicates,
                    exhaustive: run.exhaustive,
                    complete: passed && data.undefined == 0,
                },
                &self.requirements,
            )
            .map_err(|_| invalid())?;
            if data.undefined > 0 {
                reason = Some("input label arithmetic was undefined");
            } else if !report.passed() {
                reason = Some("input label requirements were not met");
            }
            result.distribution = Some(report);
            result.undefined_labels = data.undefined;
        }
        if let Some(expression) = &self.target {
            let best = data
                .best
                .map(|(score, token)| {
                    let words = choices::decode(&token).ok_or_else(invalid)?;
                    if choices::encode(&words) != token {
                        return Err(invalid());
                    }
                    let replay = if target.name.contains("::<") {
                        generic::seal(&target.name, &token)
                    } else {
                        token
                    };
                    Ok((score.parse().map_err(|_| invalid())?, replay))
                })
                .transpose()?;
            let undefined = data.passing - data.scored;
            if undefined > 0 {
                reason = Some("target score arithmetic was undefined");
            }
            result.score = Some(Score {
                expression: expression.clone(),
                proposals: data.proposals,
                scored: data.scored,
                undefined,
                best,
            });
        }
        // A threshold cannot mask a confirmed failure or a short run.
        if passed && let Some(reason) = reason {
            target.status = Status::Incomplete;
            run.status = MethodStatus::Missing;
            run.reason = Some(reason.into());
        }
        Ok(())
    }
}
