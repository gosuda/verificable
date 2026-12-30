//! Inject faults at named application calls. Put a [`Plan`] in the input to
//! [`Cases::fixed`](super::cases::Cases::fixed) or
//! [`Cases::generate`](super::cases::Cases::generate). Create a fresh injector
//! for each path and check [`Injector::finish`] before accepting the result.
//!
//! ```
//! use verificable::testing::fault::{Action, Error, Plan};
//!
//! let plan = Plan::new().on("refund.save", 1, Action::LoseResponse);
//! let mut faults = plan.injector().unwrap();
//! let mut paid = 0;
//! let mut save = || {
//!     paid += 100;
//!     Ok::<_, &str>(paid)
//! };
//! assert_eq!(faults.call("refund.save", &mut save), Err(Error::ResponseLost));
//! assert_eq!(faults.call("refund.save", save), Ok(200));
//! faults.finish().unwrap();
//! assert_eq!(paid, 200); // A retry without deduplication paid twice.
//! ```
//!
//! With the `tokio` feature, use `plan.sim_injector()` inside a simulated
//! task to record the plan and calls automatically. Observe application
//! state and return values separately with `sim::observe`. Real Tokio uses
//! `plan.injector()` and retries only the input, including the plan.

use serde::{Deserialize, Serialize};
use std::{collections::BTreeMap, io};

#[cfg(test)]
mod tests;

/// What to do on a particular call at a named point.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    /// Return [`Error::Injected`] without invoking the operation.
    Fail,
    /// Write just this many bytes at the start of the supplied buffer.
    /// Only valid for [`Injector::write`] and a nonempty, strict prefix.
    PartialWrite(usize),
    /// Run a call once. Discard a successful reply and return
    /// [`Error::ResponseLost`]. Preserve a real operation error.
    LoseResponse,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Rule {
    point: String,
    nth: usize,
    action: Action,
}

/// Reusable case data. All counters and observations belong to the path.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    rules: Vec<Rule>,
}

impl Plan {
    /// A baseline with no injected faults.
    pub fn new() -> Self {
        Self::default()
    }

    /// Schedule one action. All operations at the same point share a
    /// one-based counter, including failed attempts. [`Self::injector`]
    /// validates the rules.
    #[must_use]
    pub fn on(mut self, point: impl Into<String>, nth: usize, action: Action) -> Self {
        self.rules.push(Rule {
            point: point.into(),
            nth,
            action,
        });
        self
    }

    /// Validate the entire plan and start a fresh path.
    pub fn injector(&self) -> Result<Injector, PlanError> {
        let mut points = BTreeMap::<String, Point>::new();
        for rule in &self.rules {
            let point = rule.point.clone();
            let nth = rule.nth;
            if point.trim().is_empty() {
                return Err(PlanError::EmptyPoint);
            }
            if nth == 0 {
                return Err(PlanError::ZeroCall { point });
            }
            if rule.action == Action::PartialWrite(0) {
                return Err(PlanError::EmptyWrite { point, nth });
            }
            let state = points.entry(point.clone()).or_default();
            if state.pending.insert(nth, rule.action).is_some() {
                return Err(PlanError::Duplicate { point, nth });
            }
        }
        Ok(Injector {
            points,
            trace: Vec::new(),
            #[cfg(feature = "tokio")]
            simulated: false,
        })
    }

    /// Like [`Self::injector`], recording the plan, each attempt and its
    /// outcome with [`super::sim::observe`]. A cancelled call still records
    /// its start. Create and use this injector inside a simulated task.
    ///
    /// # Panics
    ///
    /// Recording outside a [`super::sim::Runtime`] panics.
    #[cfg(feature = "tokio")]
    pub fn sim_injector(&self) -> Result<Injector, PlanError> {
        super::sim::observe(format!("fault plan {self:?}"));
        let mut injector = self.injector()?;
        injector.simulated = true;
        Ok(injector)
    }
}

/// The operation offered to the injector.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Operation {
    Call,
    Write { bytes: usize },
}

/// Invalid configuration or incomplete fault coverage.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error, Serialize, Deserialize)]
pub enum PlanError {
    #[error("a fault point needs a nonempty name")]
    EmptyPoint,
    #[error("call numbers at {point:?} start at one")]
    ZeroCall { point: String },
    #[error("partial write at {point:?} call {nth} needs a nonempty prefix")]
    EmptyWrite { point: String, nth: usize },
    #[error("duplicate fault at {point:?} call {nth}")]
    Duplicate { point: String, nth: usize },
    #[error("{action:?} is incompatible with {operation:?} at {point:?} call {nth}")]
    Incompatible {
        point: String,
        nth: usize,
        action: Action,
        operation: Operation,
    },
    #[error("unfinished operation at {point:?} call {nth}")]
    Unfinished { point: String, nth: usize },
    #[error("{action:?} was not applied at {point:?} call {nth}")]
    NotApplied {
        point: String,
        nth: usize,
        action: Action,
    },
}

/// Distinguishes injected faults from the original error of the operation.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error<E> {
    #[error("injected failure before the operation")]
    Injected,
    #[error("the operation succeeded but its response was lost")]
    ResponseLost,
    #[error("operation failed: {0}")]
    Operation(E),
    #[error(transparent)]
    Invalid(#[from] PlanError),
}

/// The result category, without application data or error payloads.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Outcome {
    Pending,
    Returned,
    Written(usize),
    Injected,
    ResponseLost,
    OperationError,
    Invalid(PlanError),
}

/// One attempt in call order. An action is scheduled even if an operation
/// error prevents it from taking effect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Event {
    pub point: String,
    pub nth: usize,
    pub operation: Operation,
    pub action: Option<Action>,
    pub outcome: Outcome,
}

#[derive(Debug, Default)]
struct Point {
    calls: usize,
    pending: BTreeMap<usize, Action>,
}

/// Mutable state for one path. Wrap each retry in its own call.
#[derive(Debug)]
#[must_use = "check finish() before accepting the path"]
pub struct Injector {
    points: BTreeMap<String, Point>,
    trace: Vec<Event>,
    #[cfg(feature = "tokio")]
    simulated: bool,
}

impl Injector {
    /// Run the operation at most once. Only the caller decides to retry.
    pub fn call<T, E>(
        &mut self,
        point: &str,
        operation: impl FnOnce() -> Result<T, E>,
    ) -> Result<T, Error<E>> {
        let attempt = self.begin(point, Operation::Call)?;
        attempt.complete(operation(), |_| Outcome::Returned)
    }

    /// Count the call on first poll. A pre-operation fault skips even the
    /// construction of the future. Dropping a pending call fails [`Self::finish`].
    pub async fn call_async<T, E, F: Future<Output = Result<T, E>>>(
        &mut self,
        point: &str,
        operation: impl FnOnce() -> F,
    ) -> Result<T, Error<E>> {
        let attempt = self.begin(point, Operation::Call)?;
        attempt.complete(operation().await, |_| Outcome::Returned)
    }

    /// Delegate to [`io::Write::write`]. For a partial write, use
    /// [`io::Write::write_all`] on just the configured prefix and return its
    /// length. A writer error can leave effects and is returned unchanged
    /// inside [`Error::Operation`].
    pub fn write(
        &mut self,
        point: &str,
        writer: &mut (impl io::Write + ?Sized),
        bytes: &[u8],
    ) -> Result<usize, Error<io::Error>> {
        let attempt = self.begin(point, Operation::Write { bytes: bytes.len() })?;
        let result = match attempt.event.action {
            Some(Action::PartialWrite(n)) => writer.write_all(&bytes[..n]).map(|()| n),
            _ => writer.write(bytes),
        };
        attempt.complete(result, |&n| Outcome::Written(n))
    }

    /// All attempts in order, including those without a planned fault.
    pub fn trace(&self) -> &[Event] {
        &self.trace
    }

    /// Require every rule to have taken effect. Also rejects any invalid or
    /// unfinished call, even if its caller ignored the error. Check actual
    /// operation results and application state independently.
    pub fn finish(&self) -> Result<(), PlanError> {
        for event in &self.trace {
            let nth = event.nth;
            match (&event.outcome, event.action) {
                (Outcome::Invalid(error), _) => return Err(error.clone()),
                (Outcome::Pending, _) => {
                    return Err(PlanError::Unfinished {
                        point: event.point.clone(),
                        nth,
                    });
                }
                (Outcome::OperationError, Some(action)) => {
                    return Err(PlanError::NotApplied {
                        point: event.point.clone(),
                        nth,
                        action,
                    });
                }
                _ => {}
            }
        }
        for (point, state) in &self.points {
            if let Some((&nth, &action)) = state.pending.first_key_value() {
                return Err(PlanError::NotApplied {
                    point: point.clone(),
                    nth,
                    action,
                });
            }
        }
        Ok(())
    }

    fn begin<E>(&mut self, point: &str, operation: Operation) -> Result<Attempt<'_>, Error<E>> {
        let state = self.points.entry(point.to_owned()).or_default();
        state.calls += 1;
        let nth = state.calls;
        let action = state.pending.remove(&nth);
        self.trace.push(Event {
            point: point.to_owned(),
            nth,
            operation,
            action,
            outcome: Outcome::Pending,
        });
        let attempt = Attempt {
            event: self.trace.last_mut().unwrap(),
            #[cfg(feature = "tokio")]
            simulated: self.simulated,
        };
        #[cfg(feature = "tokio")]
        if self.simulated {
            super::sim::observe(format!("fault start {:?}", attempt.event));
        }
        let error = match (operation, action) {
            _ if point.trim().is_empty() => PlanError::EmptyPoint,
            (_, Some(Action::Fail)) => {
                attempt.record(Outcome::Injected);
                return Err(Error::Injected);
            }
            (_, None) | (Operation::Call, Some(Action::LoseResponse)) => return Ok(attempt),
            (Operation::Write { bytes }, Some(Action::PartialWrite(n))) if n < bytes => {
                return Ok(attempt);
            }
            (_, Some(action)) => PlanError::Incompatible {
                point: point.to_owned(),
                nth,
                action,
                operation,
            },
        };
        attempt.record(Outcome::Invalid(error.clone()));
        Err(Error::Invalid(error))
    }
}

struct Attempt<'a> {
    event: &'a mut Event,
    #[cfg(feature = "tokio")]
    simulated: bool,
}

impl Attempt<'_> {
    fn record(self, outcome: Outcome) {
        self.event.outcome = outcome;
        #[cfg(feature = "tokio")]
        if self.simulated {
            super::sim::observe(format!("fault event {:?}", self.event));
        }
    }

    fn complete<T, E>(
        self,
        result: Result<T, E>,
        success: impl FnOnce(&T) -> Outcome,
    ) -> Result<T, Error<E>> {
        match result {
            Err(error) => {
                self.record(Outcome::OperationError);
                Err(Error::Operation(error))
            }
            Ok(_) if self.event.action == Some(Action::LoseResponse) => {
                self.record(Outcome::ResponseLost);
                Err(Error::ResponseLost)
            }
            Ok(value) => {
                self.record(success(&value));
                Ok(value)
            }
        }
    }
}
