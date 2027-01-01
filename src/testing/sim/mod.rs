//! Cooperative, single-threaded [schedule models](super::schedule) for async tests.
//!
//! Use `use verificable::testing::sim as tokio` in the test build to run the
//! same async body with the operations below. Construct a fresh future and
//! fresh application state for **each path**, including replay.
//!
//! ```
//! use verificable::testing::{cases::{Cases, Status}, sim as tokio};
//! use tokio::time::{Duration, Instant, sleep};
//!
//! async fn scenario(delay: u8) -> Result<(), String> {
//!     let delay = Duration::from_secs(delay.into());
//!     let start = Instant::now();
//!     let child = tokio::spawn(async move { sleep(delay).await });
//!     child.await.unwrap();
//!     if start.elapsed() < delay {
//!         return Err("early wake".into());
//!     }
//!     Ok(())
//! }
//!
//! let report = Cases::fixed([1, 2]).check("sleep-v1",
//!     |&delay| tokio::Runtime::new(scenario(delay)), tokio::Runtime::state);
//! assert_eq!(report.status, Status::Passed);
//! ```
//!
//! Each decision polls **one** ready task once, cancels one task, delivers
//! one timer or resolves one branch-order or [stream] choice. A wake makes
//! its task runnable. Repeated wakes coalesce. Ready tasks need not run in
//! FIFO order. Time starts at zero and advances only when no work is ready.
//! At the next deadline every tied timer is a separate alternative. A woken
//! task can run before another timer at the same instant is delivered.
//!
//! Completion of the root ends the path and drops unfinished children.
//! Await children whose effects matter. A root error or an unwinding panic
//! in any task fails the path. With unfinished work, an empty ready set and
//! no timers mean [blocked](super::schedule::Outcome::Blocked). A runnable
//! path past its budget reaches [the step limit](super::schedule::Outcome::StepLimit).
//!
//! [Schedule replay](super::schedule::replay) checks runnable sets and
//! decisions. Use [case replay](super::cases::Failure::replay) with
//! [`Runtime::state`] to compare events, [observations](observe) and failure
//! as well. Replay only covers these recorded effects. Make all other
//! operations deterministic. Every poll and destructor must return. Neither
//! a step budget nor a virtual timeout can interrupt blocking code. Use
//! native Tokio property tests for OS I/O, external wakes, real time and
//! operations outside this model. Only the input can be retried there.
pub mod restart;
mod runtime;
mod select;
pub mod stream;
pub mod sync;
pub mod task;
pub mod time;

#[cfg(test)]
mod tests;

pub use crate::__verificable_sim_select as select;
pub use runtime::{Event, Failure, Runtime, State, Step};
#[doc(hidden)]
pub use select::poll_branches as __select;
pub use task::spawn;

/// Record a stable application value for comparison on case replay.
/// Include relevant state that the scheduler cannot see inside a future.
pub fn observe(value: impl Into<String>) {
    runtime::current().record(Event::Observed(value.into()));
}

/// Register one scheduler decision for the first branch to poll.
#[doc(hidden)]
pub async fn choose(branches: usize) -> usize {
    assert!(branches > 0, "at least one branch is required");
    runtime::Wait::choice(branches).await
}
