//! Tokio synchronization primitives driven by the simulation's task wakers.
//!
//! These are Tokio's own types. Channel capacity, permits, closure, lock
//! queues and cancellation therefore follow the same rules as in Tokio.
//! The simulator controls task polls, without a Tokio runtime or its
//! cooperative budget. Keep all endpoints and wakeups in the model.
//!
//! Use real Tokio property tests for blocking operations and methods such
//! as `send_timeout` that require a Tokio timer. For a deadline in a model,
//! wrap an asynchronous operation in [`super::time::timeout`].
pub use ::tokio::sync::*;
