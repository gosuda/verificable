use super::{Feedback, Generator, choices};
use serde::{Deserialize, Serialize};
use std::panic::{AssertUnwindSafe, catch_unwind};

/// A callback that unwound.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    Generate,
    Requires,
    Evaluate,
}

/// Why an input or its observations did not repeat.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ReplayError {
    #[error("generator consumed different choices")]
    Choices,
    #[error("generated input changed")]
    Input,
    #[error("precondition result changed")]
    Admission,
    #[error("failure kind or outcome changed")]
    Failure,
    #[error("score changed")]
    Score,
    #[error("observed result changed")]
    Result,
    #[error("{0:?} callback panicked")]
    Panicked(Phase),
}

/// One input and its observations. Save the complete sample to check for
/// changes. The v1 choices alone cannot detect a changed result. Use trusted
/// recordings and lossless Serde representations of your types. Loading a
/// recording does not verify it. Call [`Self::replay`] with the same callbacks.
///
/// ```
/// use verificable::testing::{cases::Generator, search::*};
///
/// let config = Config { seed: 7, mode: Mode::Targeted, cases: 8, attempts: 64, shrink: 32 };
/// let generate = |g: &mut Generator| g.number(100);
/// let requires = |&n: &u64| n > 0;
/// let evaluate = |&n: &u64| Feedback {
///     score: i128::from(n),
///     result: n as u8,
///     check: if n < 90 { Ok(()) } else { Err(String::from("over limit")) },
/// };
/// let report = run(config, generate, requires, evaluate);
/// assert_eq!(report.status, Status::Failed);
/// let saved = serde_json::to_string(report.failure().unwrap())?;
/// let original: Sample<u64, u8, String> = serde_json::from_str(&saved)?;
/// original.replay(generate, requires, evaluate)?;
/// assert_eq!(original.input, 100);
/// assert_eq!(report.shrunk.unwrap().input, 90);
/// # Ok::<(), Box<dyn std::error::Error>>(())
/// ```
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sample<C, R, K = ()> {
    /// Whether the original draw was a proposal. Reductions inherit this flag.
    pub targeted: bool,
    pub input: C,
    pub feedback: Feedback<R, K>,
    #[serde(rename = "choices", with = "tape")]
    pub(super) words: Vec<u64>,
}

impl<C, R, K> Sample<C, R, K> {
    /// The v1 tape actually consumed by the generator.
    pub fn choices(&self) -> String {
        choices::encode(&self.words)
    }

    /// Regenerate twice without a seed or search history. In both runs,
    /// check the exact tape, input and precondition before running the
    /// property. Require the recorded failure kind (or success), score and
    /// result each time. Reproducing a failure returns `Ok(())`.
    pub fn replay(
        &self,
        generate: impl Fn(&mut Generator) -> C,
        requires: impl Fn(&C) -> bool,
        evaluate: impl Fn(&C) -> Feedback<R, K>,
    ) -> Result<(), ReplayError>
    where
        C: Eq,
        R: Eq,
        K: Eq,
    {
        let property = Property {
            generate: &generate,
            requires: &requires,
            evaluate: &evaluate,
        };
        for _ in 0..2 {
            property.repeat(&self.words, &self.input, true, Some(&self.feedback))?;
        }
        Ok(())
    }
}

mod tape {
    use super::choices;
    use serde::{Deserialize, Deserializer, Serializer, de::Error};

    pub(super) fn serialize<S: Serializer>(
        words: &[u64],
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&choices::encode(words))
    }

    pub(super) fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<u64>, D::Error> {
        let token = String::deserialize(d)?;
        choices::decode(&token)
            .filter(|words| choices::encode(words) == token)
            .ok_or_else(|| D::Error::custom("invalid or noncanonical v1 choices"))
    }
}

pub(super) struct Property<'a, C, R, K> {
    pub generate: &'a dyn Fn(&mut Generator) -> C,
    pub requires: &'a dyn Fn(&C) -> bool,
    pub evaluate: &'a dyn Fn(&C) -> Feedback<R, K>,
}

pub(super) enum Attempt<C, R, K> {
    Rejected,
    Skipped,
    Checked(Sample<C, R, K>),
}

fn call<T>(phase: Phase, f: impl FnOnce() -> T) -> Result<T, ReplayError> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|_| ReplayError::Panicked(phase))
}

impl<C: Eq, R: Eq, K: Eq> Property<'_, C, R, K> {
    pub fn attempt(
        &self,
        mut generator: Generator,
        targeted: bool,
        skip: impl FnOnce(&C, &[u64]) -> bool,
    ) -> Result<Attempt<C, R, K>, ReplayError> {
        let input = call(Phase::Generate, || (self.generate)(&mut generator))?;
        let words = generator.choices();
        let admitted = call(Phase::Requires, || (self.requires)(&input))?;
        let feedback = if admitted && !skip(&input, &words) {
            Some(call(Phase::Evaluate, || (self.evaluate)(&input))?)
        } else {
            None
        };
        self.repeat(&words, &input, admitted, feedback.as_ref())?;
        Ok(match feedback {
            Some(feedback) => Attempt::Checked(Sample {
                targeted,
                input,
                feedback,
                words,
            }),
            None if admitted => Attempt::Skipped,
            None => Attempt::Rejected,
        })
    }

    fn repeat(
        &self,
        words: &[u64],
        input: &C,
        admitted: bool,
        expected: Option<&Feedback<R, K>>,
    ) -> Result<(), ReplayError> {
        let mut generator = Generator::replay(words);
        let fresh = call(Phase::Generate, || (self.generate)(&mut generator))?;
        if generator.choices() != words {
            return Err(ReplayError::Choices);
        }
        if fresh != *input {
            return Err(ReplayError::Input);
        }
        if call(Phase::Requires, || (self.requires)(&fresh))? != admitted {
            return Err(ReplayError::Admission);
        }
        let Some(expected) = expected else {
            return Ok(());
        };
        let actual = call(Phase::Evaluate, || (self.evaluate)(&fresh))?;
        if actual.check != expected.check {
            return Err(ReplayError::Failure);
        }
        if actual.score != expected.score {
            return Err(ReplayError::Score);
        }
        if actual.result != expected.result {
            return Err(ReplayError::Result);
        }
        Ok(())
    }
}
