//! Shared by the library and the generated program.
use super::{
    harness::choices,
    schedule::{Decision, Mismatch, Outcome},
};
use std::convert::TryInto;

/// Spawn order and operation index, both starting at zero.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Step {
    pub thread: usize,
    pub site: usize,
}

pub(super) const OUTCOMES: [Outcome<()>; 8] = [
    Outcome::Complete,
    Outcome::Failed(()),
    Outcome::StepLimit,
    Outcome::Blocked,
    Outcome::Diverged(Mismatch::Truncated),
    Outcome::Diverged(Mismatch::Trailing),
    Outcome::Diverged(Mismatch::RunnableChanged),
    Outcome::Diverged(Mismatch::NotRunnable),
];

pub(crate) fn encode(trace: &[Decision<Step>]) -> String {
    let mut words = Vec::new();
    for decision in trace {
        words.push(decision.runnable.len() as u64);
        for id in std::iter::once(&decision.chosen).chain(&decision.runnable) {
            words.extend([id.thread as u64, id.site as u64]);
        }
    }
    choices::encode(&words)
}

pub(crate) fn decode(text: &str) -> Option<Vec<Decision<Step>>> {
    let words = choices::decode(text)?;
    let mut words = words.into_iter();
    let mut trace = Vec::new();
    while let Some(n) = words.next() {
        let mut step = || {
            Some(Step {
                thread: words.next()?.try_into().ok()?,
                site: words.next()?.try_into().ok()?,
            })
        };
        let chosen = step()?;
        let runnable = (0..n).map(|_| step()).collect::<Option<_>>()?;
        trace.push(Decision { chosen, runnable });
    }
    Some(trace)
}
