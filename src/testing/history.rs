//! Check whether one recorded history can be explained by a sequential model.
//! Every response and the observed final state must match in the **same**
//! order. A call that returned before another began must come first. Calls
//! that overlap can take effect in either order.
//! This is a bounded linearizability check for complete histories.
//!
//! ```
//! use verificable::testing::history::{History, Verdict};
//!
//! let mut history = History::new();
//! history.invoke(1, 7_000);
//! history.invoke(2, 7_000);
//! history.respond(1, false);
//! history.respond(2, true);
//! let report = history.check(10_000u32, 3_000, 4, |balance, &amount| {
//!     let approved = amount > 0 && amount <= *balance;
//!     if approved {
//!         *balance -= amount;
//!     }
//!     Ok(approved)
//! });
//! assert_eq!(report.verdict, Verdict::Witness(vec![2, 1]));
//! ```
//!
//! Record all calls at their boundaries in one log. Use a fresh ID for
//! each attempt, including retries. Put a business key used for deduplication
//! in the input. Capture state before the first call and after all replies.
//! With the `tokio` feature, `History::simulated()` records each event with
//! `sim::observe` for case replay. Also observe the application state and
//! build a fresh history inside each simulated path.
//!
//! A witness explains only this log. The checker cannot detect omitted
//! calls, establish progress or prove an implementation correct.

mod search;
use std::fmt;

#[cfg(feature = "tokio")]
type Observer<I, R> = fn(usize, &Event<I, R>);

/// The zero-based position in [the log](History::events) is the logical time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event<I, R> {
    Invoke { id: u64, input: I },
    Respond { id: u64, response: R },
}

/// An append-only log of invocations and responses for one execution.
#[derive(Debug)]
pub struct History<I, R> {
    events: Vec<Event<I, R>>,
    #[cfg(feature = "tokio")]
    observe: Option<Observer<I, R>>,
}

impl<I, R> Default for History<I, R> {
    fn default() -> Self {
        Self::new()
    }
}

impl<I, R> History<I, R> {
    pub fn new() -> Self {
        Self {
            events: Vec::new(),
            #[cfg(feature = "tokio")]
            observe: None,
        }
    }

    /// Also send each event, including the start of a cancelled call, to
    /// [the simulator](super::sim::observe). Use stable, complete `Debug`
    /// representations of the input and response for replay.
    ///
    /// # Panics
    ///
    /// Recording events outside a simulated task panics.
    #[cfg(feature = "tokio")]
    pub fn simulated() -> Self
    where
        I: fmt::Debug,
        R: fmt::Debug,
    {
        Self {
            events: Vec::new(),
            observe: Some(|time, event| super::sim::observe(format!("history {time} {event:?}"))),
        }
    }

    /// Start an operation. [Checking](Self::check) reports duplicate IDs
    /// even if the earlier operation has already returned.
    pub fn invoke(&mut self, id: u64, input: I) {
        self.record(Event::Invoke { id, input });
    }

    /// Record the actual result, including rejections and application errors.
    pub fn respond(&mut self, id: u64, response: R) {
        self.record(Event::Respond { id, response });
    }

    fn record(&mut self, event: Event<I, R>) {
        #[cfg(feature = "tokio")]
        if let Some(observe) = self.observe {
            observe(self.events.len(), &event);
        }
        self.events.push(event);
    }

    /// All events in recording order, including invalid and pending calls.
    pub fn events(&self) -> &[Event<I, R>] {
        &self.events
    }

    /// Try at most `budget` sequential transitions, in invocation order
    /// at each branch. Check the complete log for invalid or missing events
    /// before spending any budget. Empty histories never pass.
    ///
    /// The model updates an independent clone of the current state and
    /// returns its predicted response. Use `Ok(rejection)` for an expected
    /// rejection. An `Err` or unwinding panic stops the search immediately.
    /// Use a deterministic model that returns promptly, clones with no
    /// shared mutable state, and equality covering all relevant fields.
    /// The budget cannot interrupt a call. Worst-case search is factorial.
    pub fn check<S: Clone + Eq>(
        &self,
        initial: S,
        observed: S,
        budget: usize,
        model: impl Fn(&mut S, &I) -> Result<R, String>,
    ) -> Report<S, R>
    where
        R: Clone + Eq,
    {
        let mut attempts = 0;
        let verdict = match search::validate(&self.events) {
            Ok(calls) => search::check(&calls, initial, observed, budget, model, &mut attempts),
            Err(reason) => reason,
        };
        Report { attempts, verdict }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct Report<S, R> {
    /// Model calls, including incompatible responses and model errors.
    pub attempts: usize,
    pub verdict: Verdict<S, R>,
}

/// Only a witness or an exhaustive violation gives a definite answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Verdict<S, R> {
    /// One legal sequential order of the operation IDs.
    Witness(Vec<u64>),
    /// No order matches. The conflict explains one dead end.
    Violation(Conflict<S, R>),
    Empty,
    /// All unanswered invocations, sorted by ID. No completion is assumed.
    Pending(Vec<u64>),
    /// The first malformed event, with its zero-based log position.
    Invalid {
        event: usize,
        id: u64,
        error: RecordError,
    },
    /// Another candidate required a model call beyond the budget.
    Exhausted,
    /// The model failed while trying `id` after the matching prefix.
    ModelError {
        prefix: Vec<u64>,
        id: u64,
        reason: String,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecordError {
    DuplicateInvocation,
    UnknownCall,
    DuplicateResponse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Conflict<S, R> {
    /// The first prefix where every eligible next response disagreed.
    Responses {
        prefix: Vec<u64>,
        mismatches: Vec<Mismatch<R>>,
    },
    /// Prefer the first order matching all responses if one was found.
    FinalState {
        order: Vec<u64>,
        expected: S,
        observed: S,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Mismatch<R> {
    pub id: u64,
    pub expected: R,
    pub observed: R,
}

impl<S: fmt::Debug, R: fmt::Debug> fmt::Display for Conflict<S, R> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Responses { prefix, mismatches } => {
                write!(f, "after {prefix:?}")?;
                for Mismatch {
                    id,
                    expected,
                    observed,
                } in mismatches
                {
                    write!(
                        f,
                        ", call {id} expected {expected:?}, observed {observed:?}"
                    )?;
                }
                Ok(())
            }
            Self::FinalState {
                order,
                expected,
                observed,
            } => {
                write!(
                    f,
                    "after {order:?}, expected final state {expected:?}, observed {observed:?}"
                )
            }
        }
    }
}
