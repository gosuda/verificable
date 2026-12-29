use super::super::schedule::{self, Decision, Mismatch, Model, Outcome};
use crate::dependencies::sha256;
use serde::{Deserialize, Serialize};

/// A trace with concrete input, all observations and its failure kind.
/// Use stable, complete observations. A difference invisible to both
/// `runnable` and the observer cannot be detected by replay.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failure<C, I, E, S> {
    pub(super) model: String,
    pub(super) input: C,
    pub(super) seed: u64,
    pub(super) schedule_seed: u64,
    pub(super) path_seed: Option<u64>,
    pub(super) shrunk: bool,
    pub(super) trace: Vec<Decision<I>>,
    pub(super) states: Vec<S>,
    pub(super) kind: E,
}

/// Recording and replay errors are never successful reproductions.
#[derive(Debug, thiserror::Error)]
pub enum ReplayError {
    #[error("invalid case JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid or damaged case recording")]
    Invalid,
    #[error("recorded model identity differs")]
    Model,
    #[error("recorded input differs")]
    Input,
    #[error("recorded schedule diverged: {0:?}")]
    Schedule(Mismatch),
    #[error("recorded observations differ")]
    States,
    #[error("the recorded failure did not recur")]
    Outcome,
}

// Keep the scheduler's Decision type std-only for standalone rustc workers.
type Body<C, I, E, S> = (
    String,
    C,
    u64,
    u64,
    Option<u64>,
    bool,
    Vec<(Vec<I>, I)>,
    Vec<S>,
    E,
);

impl<C, I, E, S> Failure<C, I, E, S> {
    pub fn model(&self) -> &str {
        &self.model
    }

    pub fn input(&self) -> &C {
        &self.input
    }

    /// Resolved numeric seed of the original batch.
    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Seed of the search for this input.
    pub fn schedule_seed(&self) -> u64 {
        self.schedule_seed
    }

    /// Present only for a path drawn randomly, never needed for replay.
    pub fn path_seed(&self) -> Option<u64> {
        self.path_seed
    }

    pub fn is_shrunk(&self) -> bool {
        self.shrunk
    }

    pub fn trace(&self) -> &[Decision<I>] {
        &self.trace
    }

    /// Before and after `prepare`, then after every step, including failure.
    pub fn states(&self) -> &[S] {
        &self.states
    }

    pub fn kind(&self) -> &E {
        &self.kind
    }

    /// Encode one recording with a version and a checksum over the exact
    /// JSON bytes. This detects accidental edits. It does not authenticate
    /// a writer. Use lossless, stable Serde encodings and trusted records.
    pub fn encode(&self) -> Result<String, ReplayError>
    where
        C: Serialize,
        I: Serialize,
        E: Serialize,
        S: Serialize,
    {
        let trace: Vec<_> = self
            .trace
            .iter()
            .map(|d| (&d.runnable, &d.chosen))
            .collect();
        let body = serde_json::to_string(&(
            &self.model,
            &self.input,
            self.seed,
            self.schedule_seed,
            self.path_seed,
            self.shrunk,
            trace,
            &self.states,
            &self.kind,
        ))?;
        Ok(format!("cases-v1 {}\n{body}", sha256(body.as_bytes())))
    }

    /// Load a recording without generating inputs or running the model.
    /// Call [`Self::replay`] or [`Self::replay_for`] to verify the execution.
    pub fn decode<'d>(text: &'d str) -> Result<Self, ReplayError>
    where
        C: Deserialize<'d>,
        I: Deserialize<'d> + Ord,
        E: Deserialize<'d>,
        S: Deserialize<'d>,
    {
        let (digest, body) = text
            .strip_prefix("cases-v1 ")
            .and_then(|text| text.split_once('\n'))
            .ok_or(ReplayError::Invalid)?;
        if sha256(body.as_bytes()) != digest {
            return Err(ReplayError::Invalid);
        }
        let (model, input, seed, schedule_seed, path_seed, shrunk, decisions, states, kind): Body<
            C,
            I,
            E,
            S,
        > = serde_json::from_str(body)?;
        if model.is_empty()
            || (shrunk && path_seed.is_some())
            || states.len() != decisions.len() + 2
        {
            return Err(ReplayError::Invalid);
        }
        let mut trace = Vec::new();
        for (runnable, chosen) in decisions {
            if !runnable.windows(2).all(|pair| pair[0] < pair[1])
                || runnable.binary_search(&chosen).is_err()
            {
                return Err(ReplayError::Invalid);
            }
            trace.push(Decision { runnable, chosen });
        }
        Ok(Self {
            model,
            input,
            seed,
            schedule_seed,
            path_seed,
            shrunk,
            trace,
            states,
            kind,
        })
    }

    /// Reconstruct solely from this concrete input and the exact recorded
    /// decisions. Require every observation and the same terminal violation.
    pub fn replay<M: Model<Id = I>>(
        &self,
        model: &str,
        start: impl FnOnce(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) -> Result<M, ReplayError>
    where
        M::Failure: PartialEq<E>,
        S: Eq,
    {
        if model != self.model {
            return Err(ReplayError::Model);
        }
        let mut fresh = Observed::new(start(&self.input), &observe);
        let path = schedule::replay(&mut fresh, &self.trace);
        match path.outcome {
            Outcome::Diverged(mismatch) => return Err(ReplayError::Schedule(mismatch)),
            Outcome::Failed(kind) if kind == self.kind => {}
            _ => return Err(ReplayError::Outcome),
        }
        if self.states != fresh.states {
            return Err(ReplayError::States);
        }
        Ok(fresh.model)
    }

    /// Additionally bind replay to the caller's expected input, even if
    /// two different inputs produce identical observations.
    pub fn replay_for<M: Model<Id = I>>(
        &self,
        model: &str,
        input: &C,
        start: impl FnOnce(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) -> Result<M, ReplayError>
    where
        C: Eq,
        M::Failure: PartialEq<E>,
        S: Eq,
    {
        if input != &self.input {
            return Err(ReplayError::Input);
        }
        self.replay(model, start, observe)
    }
}

pub(in crate::testing) struct Observed<'a, M, S> {
    model: M,
    observe: &'a dyn Fn(&M) -> S,
    pub states: Vec<S>,
}

impl<'a, M, S> Observed<'a, M, S> {
    pub fn new(model: M, observe: &'a dyn Fn(&M) -> S) -> Self {
        let states = vec![observe(&model)];
        Self {
            model,
            observe,
            states,
        }
    }
}

impl<M: Model, S> Model for Observed<'_, M, S> {
    type Id = M::Id;
    type Failure = M::Failure;

    fn prepare(&mut self) -> Result<(), M::Failure> {
        let result = self.model.prepare();
        self.states.push((self.observe)(&self.model));
        result
    }

    fn runnable(&self) -> Option<Vec<M::Id>> {
        self.model.runnable()
    }

    fn step(&mut self, id: M::Id) -> Result<(), M::Failure> {
        let result = self.model.step(id);
        self.states.push((self.observe)(&self.model));
        result
    }
}
