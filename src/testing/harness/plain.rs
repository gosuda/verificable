//! Runs calls with the original std types and without dependencies, so Miri
//! can interpret them. Calls only switch where a future waits.
use crate::tasks::{self, Running};
use std::{
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Wake, Waker},
};

pub mod sync {
    pub use std::sync::{
        Arc, Condvar, LockResult, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard,
        RwLockWriteGuard, TryLockError, TryLockResult, WaitTimeoutResult, Weak, atomic,
    };
}

pub fn pause() {}

struct Ready(AtomicBool);
impl Wake for Ready {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::SeqCst);
    }
}

struct Stuck;

/// Run the body. It does not complete if some call can never continue.
pub fn execute(body: Box<dyn FnOnce() + '_>) {
    if let Err(payload) = catch_unwind(AssertUnwindSafe(body))
        && !payload.is::<Stuck>()
    {
        resume_unwind(payload);
    }
}

/// Run every call to its end. Calls get the numbers 1, 2 and 3 in order.
pub fn drive(calls: Vec<Running>) {
    let mut calls: Vec<_> = calls
        .into_iter()
        .map(|call| (Some(call), Arc::new(Ready(AtomicBool::new(true)))))
        .collect();
    let mut current = None;
    tasks::quiet(false);
    while calls.iter().any(|(call, _)| call.is_some()) {
        let ready: Vec<_> = (1..=calls.len())
            .filter(|id| calls[id - 1].0.is_some() && calls[id - 1].1.0.load(Ordering::SeqCst))
            .collect();
        let Some(at) = tasks::pick(&ready, current) else {
            std::mem::forget(calls);
            resume_unwind(Box::new(Stuck));
        };
        current = Some(ready[at]);
        let (slot, flag) = &mut calls[ready[at] - 1];
        flag.0.store(false, Ordering::SeqCst);
        let waker = Waker::from(flag.clone());
        let mut context = Context::from_waker(&waker);
        if let Some(call) = slot
            && call.as_mut().poll(&mut context).is_ready()
        {
            *slot = None;
        }
    }
}
