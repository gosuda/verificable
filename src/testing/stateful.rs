//! Generate commands from live state, run their scheduled work and shrink
//! failures. A command can publish an output in a [`Bundle`] for later rules.
//! The runner checks the invariant initially, after applying each command,
//! and after each scheduled step, including the one exposing a violation.
//!
//! [`run`] samples one path. Repeat it with different seeds for more coverage.
//! Use [`replay`] on the saved concrete commands and decisions to check the
//! original failure, even if generation changes. [`minimize`] tries deleting
//! commands and schedule choices together and replays each accepted failure.
//! See `cargo run --locked --example stateful_refunds` for a lost reply,
//! a restart race and a retry after an unacknowledged payout.
//!
//! Check the result before claiming coverage. [`Status::NoRules`] can mean
//! that even the first command was unavailable. [`Error::NoWork`] means
//! an empty request. An invalid argument, a blocked schedule, an exhausted
//! decision budget or a user error returns an error instead of a test result.
//! Only [`Status::Failed`] identifies an invariant violation.
//!
//! This ticket service accidentally adds one unit to each redemption.
//!
//! ```
//! use verificable::testing::{
//!     cases::Generator,
//!     scenario::Stop,
//!     stateful::{self, Bundle, Error, Limits, Machine, Status},
//! };
//!
//! #[derive(Default)]
//! struct Tickets {
//!     issued: Bundle<usize>,
//!     redemption: Option<(usize, usize)>,
//! }
//!
//! #[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
//! enum Rule { Issue, Redeem }
//!
//! impl Machine for Tickets {
//!     type Rule = Rule;
//!     type Input = usize;
//!     type Task = (); // This model has no scheduled work.
//!     type Observation = (Bundle<usize>, Option<(usize, usize)>);
//!     type Failure = &'static str;
//!
//!     fn enabled(&self) -> Vec<Rule> {
//!         if self.issued.is_empty() { vec![Rule::Issue] } else { vec![Rule::Redeem] }
//!     }
//!     fn draw(&self, rule: Rule, g: &mut Generator) -> Result<usize, Error> {
//!         match rule {
//!             Rule::Issue => Ok(g.number(99) as usize),
//!             Rule::Redeem => self.issued.draw(g).ok_or(Error::Invalid("empty".into())),
//!         }
//!     }
//!     fn precondition(&self, rule: Rule, &input: &usize) -> Result<Vec<usize>, Error> {
//!         match rule {
//!             Rule::Issue if input > 99 => Err(Error::Invalid("ticket amount".into())),
//!             Rule::Issue => Ok(vec![]),
//!             Rule::Redeem => {
//!                 self.issued.get(input)?;
//!                 Ok(vec![input]) // Keep the command that issued this ticket.
//!             }
//!         }
//!     }
//!     fn apply(&mut self, id: usize, rule: Rule, &input: &usize) -> Result<(), Error> {
//!         match rule {
//!             Rule::Issue => self.issued.insert(id, input)?,
//!             Rule::Redeem => {
//!                 let amount = self.issued.take(input)?;
//!                 self.redemption = Some((amount, amount + 1));
//!             }
//!         }
//!         Ok(())
//!     }
//!     fn observe(&self) -> Self::Observation { (self.issued.clone(), self.redemption) }
//!     fn invariant(&self) -> Result<(), Self::Failure> {
//!         if self.redemption.is_some_and(|(amount, paid)| amount != paid) {
//!             return Err("wrong credit");
//!         }
//!         Ok(())
//!     }
//! }
//!
//! let run = stateful::run(42, Limits::default(), Tickets::default())?;
//! assert_eq!(run.status, Status::Failed("wrong credit"));
//! assert_eq!(run.commands[1].requires, [0]);
//! let report = stateful::minimize(&run, 20, Tickets::default)?;
//! assert_eq!(report.stop, Stop::LocalMinimum);
//! stateful::replay(Tickets::default(), &run.commands, &run)?;
//! # Ok::<_, Box<dyn std::error::Error>>(())
//! ```
//!
//! Use deterministic, terminating callbacks and fresh, isolated state. A
//! budget cannot interrupt a callback. Panics propagate. Replay checks the
//! selected rules for eligibility, the full scheduled choices and supplied
//! observations. It cannot see omitted state or unchosen rule changes,
//! schedule OS threads, establish liveness or prove a property.

mod bundle;
mod reduce;
mod runner;

pub use bundle::{Bundle, ValueError};
pub use reduce::{Part, minimize};
pub use runner::{execute, generate, replay, run};

use super::{
    cases::Generator,
    scenario::Step,
    schedule::{Decision, Mismatch},
};

/// Bounds for one generated sequence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Limits {
    /// Number of commands requested. Zero skips setup and returns [`Error::NoWork`].
    /// A violation or lack of rules may end a run early.
    pub commands: usize,
    /// Total scheduled decisions across commands. Forced decisions count too.
    /// Zero allows only synchronous commands.
    pub steps: usize,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            commands: 32,
            steps: 256,
        }
    }
}

/// A rule and its concrete arguments. The enclosing [`Step`] carries the
/// stable command ID and the IDs returned by [`Machine::precondition`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Command<R, A> {
    pub rule: R,
    pub input: A,
}

/// Result of checking a path. None of these establishes exhaustive coverage.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Status<K> {
    /// Checked the requested commands and their scheduled work.
    Sampled,
    /// There was no enabled rule. Check `commands.len()` for the prefix tried.
    NoRules,
    /// The first invariant violation, possibly before the first command.
    Failed(K),
}

/// A rejected or interrupted path is distinct from an invariant violation.
/// Return `Invalid` from a precondition and `User` for an unexpected problem
/// such as a failed test fixture. Shrinking skips invalid inputs and unavailable
/// bundle values. A user error interrupts the search.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    #[error("no commands requested")]
    NoWork,
    #[error("invalid command: {0}")]
    Invalid(String),
    #[error(transparent)]
    Value(#[from] ValueError),
    #[error("machine error: {0}")]
    User(String),
    #[error("schedule budget exhausted in command {0}")]
    StepLimit(usize),
    #[error("all tasks blocked in command {0}")]
    Blocked(usize),
    #[error("commands differ from the recording")]
    Input,
    #[error("expected one schedule per command")]
    Schedules,
    #[error("schedule changed in command {command}: {mismatch:?}")]
    Schedule { command: usize, mismatch: Mismatch },
    #[error("commands remain after a violation")]
    Trailing,
    #[error("recorded observations differ")]
    Observations,
    #[error("the recorded outcome changed")]
    Outcome,
}

/// Live state for one path. Put the system under test, any reference model
/// and the bundles in this value. Each command runs to quiescence before
/// selecting another rule. To model concurrency, enqueue work in `apply`
/// and return its enabled task IDs from `runnable`.
pub trait Machine {
    /// Stable rule identities. Selection uses sorted, unique identities.
    type Rule: Copy + Ord;
    /// Concrete, replayable arguments for a rule.
    type Input: Clone + Eq;
    /// Stable scheduled task identities. Use `()` for purely synchronous rules.
    type Task: Copy + Ord;
    /// Include every relevant result and state field, including bundle contents.
    type Observation: Eq;
    /// A stable violation kind. Put input-dependent details in the observation.
    type Failure: Clone + Eq;

    /// Applicable rules in the current state. Empty stops generation.
    fn enabled(&self) -> Vec<Self::Rule>;

    /// Generate arguments for one enabled rule. Use only `g` for randomness.
    /// Generation is never called during replay or minimization.
    fn draw(&self, rule: Self::Rule, g: &mut Generator) -> Result<Self::Input, Error>;

    /// Validate arguments in the current state before mutation, also on
    /// replay and every shrink attempt. Return earlier command IDs that
    /// produced required values or effects. Deleting a producer then
    /// removes its transitive dependents. Use `bundle.get(id)?` to check
    /// that a value is still live. Dependencies are sorted and deduplicated.
    fn precondition(&self, _rule: Self::Rule, _input: &Self::Input) -> Result<Vec<usize>, Error> {
        Ok(Vec::new())
    }

    /// Perform the command. An output can be stored under `id` in a bundle.
    /// IDs start at zero and can have gaps after shrinking.
    fn apply(&mut self, id: usize, rule: Self::Rule, input: &Self::Input) -> Result<(), Error>;

    /// `None` ends this command. `Some(vec![])` means unfinished but blocked.
    fn runnable(&self) -> Option<Vec<Self::Task>> {
        None
    }

    /// Perform one scheduled operation selected from `runnable`.
    fn step(&mut self, _task: Self::Task) -> Result<(), Error> {
        Err(Error::User(
            "a runnable task needs a step implementation".into(),
        ))
    }

    /// Capture comparable state before each invariant check.
    fn observe(&self) -> Self::Observation;

    /// Check the initial state, each command and each scheduled operation.
    fn invariant(&self) -> Result<(), Self::Failure>;
}

/// A concrete path. Keep the original even when a reduction succeeds.
#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct Run<C, I, S, K> {
    /// Present for [`run`]. Replay uses only concrete inputs and decisions.
    pub seed: Option<u64>,
    /// Commands executed up to and including the first violation.
    pub commands: Vec<Step<C>>,
    /// One exact trace per command, including forced decisions.
    pub schedules: Vec<Vec<Decision<I>>>,
    /// Initial observation, then one after each command and each task step.
    pub observations: Vec<S>,
    pub status: Status<K>,
    /// Decision budget for the path and each reduction attempt.
    pub step_limit: usize,
}

impl<C, I, S, K> Run<C, I, S, K> {
    /// Number of concrete scheduler decisions, including forced choices.
    pub fn decisions(&self) -> usize {
        self.schedules.iter().map(Vec::len).sum()
    }

    fn validate(&self) -> Result<(), Error> {
        if self.commands.len() != self.schedules.len() {
            return Err(Error::Schedules);
        }
        let mut remaining = self.step_limit;
        for (command, trace) in self.commands.iter().zip(&self.schedules) {
            remaining = remaining
                .checked_sub(trace.len())
                .ok_or(Error::StepLimit(command.id))?;
        }
        Ok(())
    }
}

/// A command with its original occurrence ID and prerequisites.
pub type StepOf<M> = Step<Command<<M as Machine>::Rule, <M as Machine>::Input>>;

/// A path with the concrete types supplied by a machine.
pub type RunOf<M> = Run<
    Command<<M as Machine>::Rule, <M as Machine>::Input>,
    <M as Machine>::Task,
    <M as Machine>::Observation,
    <M as Machine>::Failure,
>;
