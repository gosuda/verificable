//! Check whether one recorded history can be explained by a sequential model.
//! Every response and the observed final state must match in the **same**
//! order. A call that returned before another began must come first. Calls
//! that overlap can take effect in either order.
//! This bounded linearizability check also enforces real-time order when
//! one operation represents an entire transaction. Snapshot isolation
//! needs a different check because two writers can read the same snapshot.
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
//! in the input. Capture state before the first call and after all outcomes.
//! With the `tokio` feature, `History::simulated()` records each event with
//! `sim::observe` for case replay. Also observe the application state and
//! build a fresh history inside each simulated path.
//!
//! Use [`History::unknown`] for a recorded end with an unknown result.
//! The operation may have run once or never. Leaving out the end entirely
//! gives [`Verdict::Pending`], for example when a task was cancelled.
//!
//! ```
//! use verificable::testing::history::{History, Resolution, Verdict};
//!
//! let mut log = History::new();
//! log.invoke(1, 70);
//! log.unknown(1);
//! log.invoke(2, 70);
//! log.respond(2, ());
//! let report = log.check(0, 70, 3, |paid, amount| {
//!     *paid += amount;
//!     Ok(())
//! });
//! assert_eq!(report.verdict, Verdict::Witness(vec![2]));
//! assert_eq!(log.resolutions(&report.verdict), Some(vec![Resolution::Skipped(1)]));
//! ```
//!
//! A witness explains only this log. The checker cannot detect omitted
//! calls, establish progress or prove an implementation correct.

mod search;
use std::{collections::BTreeSet, fmt};

#[cfg(feature = "tokio")]
type Observer<I, R> = fn(usize, &Event<I, R>);

/// The zero-based position in [the timeline](History::timeline) is the logical time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event<I, R> {
    Invoke { id: u64, input: I },
    Respond { id: u64, response: R },
}

/// How one witness explained an unknown result. Another witness could
/// make a different choice if both explain the observations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resolution {
    /// The model ran once for this call ID. Its reply is unconstrained.
    Applied(u64),
    /// This call ID was omitted from the order and had no effect.
    Skipped(u64),
}

/// An append-only log of invocations and outcomes for one execution.
#[derive(Debug)]
pub struct History<I, R> {
    events: Vec<Event<I, R>>,
    // (timeline position, ID). Keep the two-variant Event API and the
    // original event slice for callers that only record actual replies.
    unknowns: Vec<(usize, u64)>,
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
            unknowns: Vec::new(),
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
            observe: Some(|time, event| super::sim::observe(format!("history {time} {event:?}"))),
            ..Self::new()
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

    /// End a call that either took effect once by this point or never did.
    /// Use a fresh ID for the next attempt. If the call might still take
    /// effect later, leave it pending until that possibility is resolved.
    pub fn unknown(&mut self, id: u64) {
        let time = self.events.len() + self.unknowns.len();
        #[cfg(feature = "tokio")]
        if self.observe.is_some() {
            super::sim::observe(format!("history {time} Unknown {{ id: {id} }}"));
        }
        self.unknowns.push((time, id));
    }

    fn record(&mut self, event: Event<I, R>) {
        #[cfg(feature = "tokio")]
        if let Some(observe) = self.observe {
            observe(self.events.len() + self.unknowns.len(), &event);
        }
        self.events.push(event);
    }

    /// Invocations and actual replies in recording order. Use [`Self::timeline`]
    /// to include explicit unknown outcomes and resolve error positions.
    pub fn events(&self) -> &[Event<I, R>] {
        &self.events
    }

    /// The complete log. An explicit unknown is a response with `None`.
    /// A recorded response, even an optional one, is always wrapped in `Some`.
    pub fn timeline(&self) -> impl Iterator<Item = Event<&I, Option<&R>>> {
        let mut unknowns = self.unknowns.iter().peekable();
        let mut events = self.events.iter();
        let mut position = 0;
        std::iter::from_fn(move || {
            let time = position;
            position += 1;
            if let Some(&(_, id)) = unknowns.next_if(|&&(at, _)| at == time) {
                return Some(Event::Respond { id, response: None });
            }
            Some(match events.next()? {
                Event::Invoke { id, input } => Event::Invoke { id: *id, input },
                Event::Respond { id, response } => Event::Respond {
                    id: *id,
                    response: Some(response),
                },
            })
        })
    }

    /// Explain each unknown in marker order for a witness from this log.
    /// Returns `None` for any other verdict.
    pub fn resolutions<S>(&self, verdict: &Verdict<S, R>) -> Option<Vec<Resolution>> {
        let Verdict::Witness(order) = verdict else {
            return None;
        };
        let applied: BTreeSet<_> = order.iter().copied().collect();
        Some(
            self.unknowns
                .iter()
                .map(|&(_, id)| {
                    if applied.contains(&id) {
                        Resolution::Applied(id)
                    } else {
                        Resolution::Skipped(id)
                    }
                })
                .collect(),
        )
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
    /// For an unknown, try the transition first, accepting any predicted
    /// reply. On backtracking try omitting it without another model call.
    /// The budget cannot interrupt a call. Worst-case search is factorial
    /// in the number of calls with two choices for each unknown.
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
        let verdict = match search::validate(self) {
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
    /// One legal sequential order. Each unknown appears once if applied
    /// and is absent if skipped. See [`History::resolutions`].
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
