//! Local tasks. Dropping a join handle detaches its task. An abort takes
//! effect at a separate cancellation step, never in the middle of a poll.

use super::runtime::{self, Event};
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    fmt,
    future::poll_fn,
    pin::Pin,
    rc::Rc,
    sync::{
        Arc, Mutex, Weak,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Wake, Waker},
};

/// Stable within a path. The root is zero, then tasks in spawn order.
#[derive(
    Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize,
)]
pub struct Id(pub(super) usize);

impl fmt::Display for Id {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

/// The task being polled in this simulation.
pub fn id() -> Id {
    runtime::current().running.get()
}

/// Yield to a new scheduling decision. The same task may be chosen again.
pub async fn yield_now() {
    let mut yielded = false;
    poll_fn(|cx| {
        if yielded {
            Poll::Ready(())
        } else {
            yielded = true;
            runtime::current().record(Event::Yield(id()));
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    })
    .await
}

// A Waker must be Send + Sync. Only the ready bit and the event log are
// shared. Neither a stale waker nor a join handle keeps the executor alive.
pub(super) struct Signal {
    pub id: Id,
    pub ready: AtomicBool,
    pub events: Weak<Mutex<Vec<Event>>>,
}

impl Wake for Signal {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.ready.store(true, Ordering::Relaxed);
        if let Some(events) = self.events.upgrade() {
            events.lock().unwrap().push(Event::Wake(self.id));
        }
    }
}

#[derive(Default)]
pub(super) struct Control {
    pub abort: Cell<bool>,
    finished: Cell<bool>,
    waiter: RefCell<Option<Waker>>,
}

impl Control {
    pub fn finish(&self) {
        self.finished.set(true);
        if let Some(waker) = self.waiter.take() {
            waker.wake();
        }
    }
}

/// Spawn without polling. Both the future and its result stay local.
pub fn spawn<F: Future + 'static>(future: F) -> JoinHandle<F::Output> {
    let result = Rc::new(RefCell::new(None));
    let output = result.clone();
    let core = runtime::current();
    let (id, control) = core.add(async move {
        let value = future.await;
        output.replace(Some(value));
        Ok(())
    });
    JoinHandle {
        abort: AbortHandle {
            id,
            control,
            owner: Rc::downgrade(&core),
        },
        result,
        consumed: false,
    }
}

/// A cloneable cancellation request handle.
#[derive(Clone)]
pub struct AbortHandle {
    id: Id,
    control: Rc<Control>,
    owner: std::rc::Weak<runtime::Core>,
}

impl AbortHandle {
    pub fn id(&self) -> Id {
        self.id
    }

    /// Idempotent. A task that has already finished keeps its result.
    pub fn abort(&self) {
        let core = runtime::current_for(&self.owner);
        if !self.is_finished() && !self.control.abort.replace(true) {
            core.record(Event::Abort(self.id));
        }
    }

    pub fn is_finished(&self) -> bool {
        self.control.finished.get()
    }
}

/// Await a child result or the completion of its cancellation.
#[must_use = "dropping the handle detaches the task"]
pub struct JoinHandle<T> {
    abort: AbortHandle,
    result: Rc<RefCell<Option<T>>>,
    consumed: bool,
}

impl<T> JoinHandle<T> {
    pub fn id(&self) -> Id {
        self.abort.id()
    }

    pub fn abort(&self) {
        self.abort.abort();
    }

    pub fn abort_handle(&self) -> AbortHandle {
        self.abort.clone()
    }

    pub fn is_finished(&self) -> bool {
        self.abort.is_finished()
    }
}

impl<T> Future for JoinHandle<T> {
    type Output = Result<T, JoinError>;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let core = runtime::current_for(&self.abort.owner);
        if !self.is_finished() {
            self.abort.control.waiter.replace(Some(cx.waker().clone()));
            return Poll::Pending;
        }
        assert!(!self.consumed, "join handle polled after completion");
        self.consumed = true;
        core.record(Event::Joined(self.id()));
        Poll::Ready(self.result.take().ok_or(JoinError(self.id())))
    }
}

impl<T> Drop for JoinHandle<T> {
    fn drop(&mut self) {
        // Detach without leaving a spurious notification for the joiner.
        self.abort.control.waiter.take();
    }
}

/// Only cancellation reaches a joiner. A panic fails the simulation
/// immediately, including a panic in a detached task.
#[derive(Debug, thiserror::Error)]
#[error("task {0} was cancelled")]
pub struct JoinError(Id);

impl JoinError {
    pub fn id(&self) -> Id {
        self.0
    }

    pub fn is_cancelled(&self) -> bool {
        true
    }
}
