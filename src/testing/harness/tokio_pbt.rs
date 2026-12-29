//! One real Tokio runtime per input. Only the arguments are replayable.
use crate::{
    choices::Source,
    rt::{self, Arb, Verdict},
};
use tokio::runtime::{Builder, Runtime};

/// The entire surface of the `tokio` crate visible in the subject. In
/// particular it cannot create another runtime or spawn blocking threads.
pub mod subject {
    pub use tokio::{join, pin, select, spawn, sync, time, try_join};

    pub mod task {
        pub use tokio::task::{AbortHandle, JoinError, JoinHandle, spawn, yield_now};
    }
}

/// Same restricted standard library as the plain async checker.
pub mod sync {
    pub use std::sync::{
        Arc, Condvar, LockResult, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard,
        RwLockWriteGuard, TryLockError, TryLockResult, Weak, atomic,
    };
}

impl<T: Arb> Arb for tokio::sync::Mutex<T> {
    fn arb(s: &mut Source) -> Self {
        Self::new(T::arb(s))
    }
    fn show(&mut self) -> String {
        format!("Mutex::new({})", self.get_mut().show())
    }
    fn copy(&self) -> Option<Self> {
        self.try_lock().ok()?.copy().map(Self::new)
    }
}

/// Enter before checking the contracts. Keep the runtime alive while the
/// result and arguments are dropped, then shut down all outstanding tasks
/// before the watchdog stops timing this input.
pub fn run(test: impl FnOnce(&Runtime) -> Verdict) -> Result<Verdict, String> {
    let runtime = Builder::new_current_thread()
        .enable_time()
        .build()
        .unwrap_or_else(|error| rt::unavailable(&format!("cannot start Tokio: {error}")));
    rt::guard(move || {
        let _entered = runtime.enter();
        test(&runtime)
    })
}
