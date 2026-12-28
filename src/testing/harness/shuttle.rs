//! Runs calls on shuttle, which can switch at every lock and atomic
//! operation. All of it stays on one thread of the operating system.
use crate::{
    choices::Source,
    rt::Arb,
    tasks::{self, Running},
};
use shuttle::{
    Config, FailurePersistence, MaxSteps, Runner,
    scheduler::{Schedule, Scheduler, Task, TaskId},
};
use std::{
    cell::Cell,
    panic::{AssertUnwindSafe, catch_unwind, resume_unwind},
};

pub mod sync {
    pub use shuttle::sync::{
        Condvar, Mutex, MutexGuard, RwLock, RwLockReadGuard, RwLockWriteGuard, WaitTimeoutResult,
        atomic,
    };
    pub use std::sync::{Arc, LockResult, PoisonError, TryLockError, TryLockResult, Weak};
}

/// Let another call run here.
pub fn pause() {
    shuttle::thread::yield_now();
}

/// Runs the body once and asks the recorded choices at every step.
struct Recorded {
    started: bool,
}

impl Scheduler for Recorded {
    fn new_execution(&mut self) -> Option<Schedule> {
        let first = !std::mem::replace(&mut self.started, true);
        first.then(|| Schedule::new(0))
    }

    fn next_task(
        &mut self,
        ready: &[&Task],
        current: Option<TaskId>,
        _yielding: bool,
    ) -> Option<TaskId> {
        let ids: Vec<usize> = ready.iter().map(|task| task.id().into()).collect();
        tasks::pick(&ids, current.map(usize::from)).map(|at| ready[at].id())
    }

    fn next_u64(&mut self) -> u64 {
        0
    }
}

struct Body(Cell<Option<Box<dyn FnOnce()>>>);
// Shuttle runs the body on the thread that called it.
unsafe impl Send for Body {}
unsafe impl Sync for Body {}

impl Body {
    fn run(&self) {
        if let Some(body) = self.0.take() {
            body();
        }
    }
}

/// Run the body. It does not complete if some call can never continue.
pub fn execute(body: Box<dyn FnOnce() + '_>) {
    // After a deadlock, shuttle never resumes the stack that uses the body.
    let body: Box<dyn FnOnce()> = unsafe { std::mem::transmute(body) };
    let body = Body(Cell::new(Some(body)));
    let mut config = Config::new();
    config.failure_persistence = FailurePersistence::None;
    config.silence_warnings = true;
    config.max_steps = MaxSteps::None;
    let runner = Runner::new(Recorded { started: false }, config);
    let result = catch_unwind(AssertUnwindSafe(|| runner.run(move || body.run())));
    if let Err(payload) = result {
        let text = payload
            .downcast_ref::<String>()
            .map(String::as_str)
            .or_else(|| payload.downcast_ref::<&str>().copied());
        if !text.is_some_and(|text| text.starts_with("deadlock!")) {
            resume_unwind(payload);
        }
    }
}

/// Run every call to its end. Calls get the numbers 1, 2 and 3 in order.
pub fn drive(calls: Vec<Running>) {
    let calls: Vec<_> = calls.into_iter().map(shuttle::future::spawn_local).collect();
    tasks::quiet(false);
    shuttle::future::block_on(async move {
        for call in calls {
            let _ = call.await;
        }
    });
}

// Only this thread uses the value, which nothing else can see yet.
synchronized!([shuttle::sync] value => unsafe { value.raw_load() });
