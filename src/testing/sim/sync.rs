//! Tokio synchronization primitives driven by the simulation's task wakers.
//!
//! These are Tokio's own types. Channel capacity, permits, closure, lock
//! queues and cancellation therefore follow the same rules as in Tokio.
//! Drive the simulator outside a Tokio runtime and its cooperative budget.
//! Keep all endpoints and wakeups in the model.
//!
//! Use real Tokio property tests for blocking operations and methods such
//! as `send_timeout` that require a Tokio timer. For a deadline in a model,
//! wrap an asynchronous operation in [`super::time::timeout`]. Test
//! `watch` and `Barrier` with real Tokio. The randomized distribution of
//! `watch` waiters can change the order of wakeups on replay, and some
//! Tokio 1.x versions implement `Barrier` with `watch`.
pub use ::tokio::sync::{
    AcquireError, MappedMutexGuard, Mutex, MutexGuard, Notify, OnceCell, OwnedMappedMutexGuard,
    OwnedMutexGuard, OwnedRwLockMappedWriteGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard,
    OwnedSemaphorePermit, RwLock, RwLockMappedWriteGuard, RwLockReadGuard, RwLockWriteGuard,
    Semaphore, SemaphorePermit, SetError, TryAcquireError, TryLockError, broadcast, futures, mpsc,
    oneshot,
};

#[cfg(test)]
mod tests;
