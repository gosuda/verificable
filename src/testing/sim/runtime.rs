use super::{
    task::{Control, Id, Signal},
    time::Instant,
};
use crate::testing::schedule::Model;
use serde::{Deserialize, Serialize};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    rc::{Rc, Weak},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    task::{Context, Poll, Waker},
};

/// The choices of one schedule decision. Task and registration numbers
/// start over in each model. A timer includes its absolute virtual time.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Step {
    Poll(Id),
    Cancel(Id),
    Timer {
        task: Id,
        ticket: usize,
        deadline: Instant,
    },
    Choose {
        task: Id,
        ticket: usize,
        branch: usize,
    },
}

/// Effects within a single step, in execution order. Wake records include
/// repeated notifications, even when the task was already ready.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Event {
    Spawn(Id),
    Wake(Id),
    Yield(Id),
    Abort(Id),
    Cancelled(Id),
    Completed(Id),
    Joined(Id),
    TimerCreated(Instant),
    RegisteredTimer { ticket: usize, deadline: Instant },
    RegisteredChoice { ticket: usize, branches: usize },
    Removed(usize),
    Timeout { expired: bool },
    Observed(String),
}

/// Snapshot after one step. Case recordings collect these in trace order.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct State {
    pub now: Instant,
    pub events: Vec<Event>,
}

/// A model failure. Blocking and budget exhaustion are separate scheduler
/// outcomes, so neither can yield a passing or a reproduced path.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure {
    Root(String),
    Panic { task: Id, message: String },
    InvalidStep,
    Reused,
}

const ROOT: Id = Id(0);

struct Task {
    future: Pin<Box<dyn Future<Output = Result<(), String>>>>,
    signal: Arc<Signal>,
    control: Rc<Control>,
}

#[derive(Default)]
pub(super) struct Core {
    pub now: Cell<Instant>,
    pub running: Cell<Id>,
    next_task: Cell<usize>,
    tasks: RefCell<BTreeMap<Id, Task>>,
    next_ticket: Cell<usize>,
    pending: RefCell<BTreeMap<usize, Pending>>,
    events: Arc<Mutex<Vec<Event>>>,
    closing: Cell<bool>,
}

thread_local! {
    static CURRENT: RefCell<Option<Rc<Core>>> = const { RefCell::new(None) };
}

pub(super) fn current() -> Rc<Core> {
    CURRENT.with_borrow(|core| {
        core.clone()
            .expect("this operation requires a sim::Runtime")
    })
}

pub(super) fn current_for(owner: &Weak<Core>) -> Rc<Core> {
    let core = current();
    assert!(
        owner.ptr_eq(&Rc::downgrade(&core)),
        "a handle or wait crossed simulation paths"
    );
    core
}

impl Core {
    pub fn record(&self, event: Event) {
        self.events.lock().unwrap().push(event);
    }

    pub fn add(
        &self,
        future: impl Future<Output = Result<(), String>> + 'static,
    ) -> (Id, Rc<Control>) {
        assert!(
            !self.closing.get(),
            "cannot spawn during simulation shutdown"
        );
        let id = Id(self.next_task.get());
        self.next_task.set(id.0 + 1);
        let control = Rc::new(Control::default());
        let signal = Arc::new(Signal {
            id,
            ready: AtomicBool::new(true),
            events: Arc::downgrade(&self.events),
        });
        self.tasks.borrow_mut().insert(
            id,
            Task {
                future: Box::pin(future),
                signal,
                control: control.clone(),
            },
        );
        if id != ROOT {
            self.record(Event::Spawn(id));
        }
        (id, control)
    }

    // No borrow of the task or registration maps crosses a call to user
    // code. Spawning and dropping nested futures can update both maps.
    fn execute(&self, step: Step) -> Result<(), Failure> {
        match step {
            Step::Poll(id) | Step::Cancel(id) => {
                self.running.set(id);
                let mut task = self.tasks.borrow_mut().remove(&id).unwrap();
                if let Step::Poll(_) = step {
                    task.signal.ready.store(false, Ordering::Relaxed);
                    let waker = Waker::from(task.signal.clone());
                    match task.future.as_mut().poll(&mut Context::from_waker(&waker)) {
                        Poll::Pending => {
                            self.tasks.borrow_mut().insert(id, task);
                            return Ok(());
                        }
                        Poll::Ready(Err(message)) => return Err(Failure::Root(message)),
                        Poll::Ready(Ok(())) => {}
                    }
                }
                self.finish(id, task, matches!(step, Step::Cancel(_)));
            }
            Step::Timer {
                task,
                ticket,
                deadline,
            } => {
                self.now.set(self.now.get().max(deadline));
                self.deliver(task, ticket, 0);
            }
            Step::Choose {
                task,
                ticket,
                branch,
            } => self.deliver(task, ticket, branch),
        }
        Ok(())
    }

    fn finish(&self, id: Id, task: Task, cancelled: bool) {
        drop(task.future);
        self.record(if cancelled {
            Event::Cancelled(id)
        } else {
            Event::Completed(id)
        });
        task.control.finish();
    }

    fn deliver(&self, task: Id, ticket: usize, value: usize) {
        self.running.set(task);
        let pending = self.pending.borrow_mut().remove(&ticket).unwrap();
        pending.value.set(Some(value));
        pending.waker.wake();
    }
}

/// A single-use [`Model`]. Construct a new one for every run and replay.
pub struct Runtime {
    core: Rc<Core>,
    started: bool,
}

impl Runtime {
    pub fn new(root: impl Future<Output = Result<(), String>> + 'static) -> Self {
        let core = Rc::new(Core::default());
        core.add(root);
        Self {
            core,
            started: false,
        }
    }

    /// Pass this observer to [`Cases::check`](crate::testing::cases::Cases::check)
    /// and to the resulting failure's replay method.
    pub fn state(&self) -> State {
        State {
            now: self.core.now.get(),
            events: self.core.events.lock().unwrap().clone(),
        }
    }

    fn enter(&self, f: impl FnOnce() -> Result<(), Failure>) -> Result<(), Failure> {
        let previous = CURRENT.replace(Some(self.core.clone()));
        let result = catch_unwind(AssertUnwindSafe(f));
        CURRENT.set(previous);
        result.unwrap_or_else(|payload| {
            Err(Failure::Panic {
                task: self.core.running.get(),
                message: payload
                    .downcast_ref::<String>()
                    .cloned()
                    .or_else(|| payload.downcast_ref::<&str>().map(|s| s.to_string()))
                    .unwrap_or_else(|| "non-string panic payload".into()),
            })
        })
    }

    fn shutdown(&self) -> Result<(), Failure> {
        self.core.closing.set(true);
        let mut result = Ok(());
        let tasks = self.core.tasks.take();
        for (id, task) in tasks {
            self.core.running.set(id);
            let dropped = self.enter(|| {
                self.core.finish(id, task, true);
                Ok(())
            });
            result = result.and(dropped);
        }
        result
    }
}

impl Drop for Runtime {
    fn drop(&mut self) {
        // Also release suspended futures after an interruption or divergence.
        let _ = self.shutdown();
    }
}

impl Model for Runtime {
    type Id = Step;
    type Failure = Failure;

    fn prepare(&mut self) -> Result<(), Failure> {
        if self.started {
            return Err(Failure::Reused);
        }
        self.started = true;
        Ok(())
    }

    fn runnable(&self) -> Option<Vec<Step>> {
        let core = &self.core;
        if core.closing.get() {
            return None;
        }
        let mut ready = Vec::new();
        for (&id, task) in core.tasks.borrow().iter() {
            if task.control.abort.get() {
                ready.push(Step::Cancel(id));
            } else if task.signal.ready.load(Ordering::Relaxed) {
                ready.push(Step::Poll(id));
            }
        }
        let pending = core.pending.borrow();
        let mut next = None;
        for (&ticket, wait) in pending.iter() {
            match wait.trigger {
                Trigger::Timer(deadline) => {
                    next = Some(next.map_or(deadline, |t: Instant| t.min(deadline)));
                }
                Trigger::Choice(count) => {
                    ready.extend((0..count).map(|branch| Step::Choose {
                        task: wait.task,
                        ticket,
                        branch,
                    }));
                }
            }
        }
        if let Some(earliest) = next
            && (ready.is_empty() || earliest <= core.now.get())
        {
            for (&ticket, wait) in pending.iter() {
                if let Trigger::Timer(deadline) = wait.trigger
                    && deadline == earliest
                {
                    ready.push(Step::Timer {
                        task: wait.task,
                        ticket,
                        deadline,
                    });
                }
            }
        }
        Some(ready)
    }

    fn step(&mut self, step: Step) -> Result<(), Failure> {
        if !self.runnable().is_some_and(|ready| ready.contains(&step)) {
            return Err(Failure::InvalidStep);
        }
        self.core.events.lock().unwrap().clear();
        let result = self.enter(|| self.core.execute(step));
        if result.is_err() || !self.core.tasks.borrow().contains_key(&ROOT) {
            return result.and(self.shutdown());
        }
        Ok(())
    }
}

#[derive(Clone, Copy)]
enum Trigger {
    Timer(Instant),
    Choice(usize),
}

struct Pending {
    task: Id,
    trigger: Trigger,
    waker: Waker,
    value: Rc<Cell<Option<usize>>>,
}

// A dropped future withdraws its own registration, including a losing
// select branch or a timed-out inner sleep. Never reuse a ticket.
pub(super) struct Wait {
    owner: Weak<Core>,
    trigger: Trigger,
    value: Rc<Cell<Option<usize>>>,
    ticket: Option<usize>,
}

impl Wait {
    pub fn timer(deadline: Instant) -> Self {
        Self::new(Trigger::Timer(deadline))
    }

    pub fn choice(count: usize) -> Self {
        Self::new(Trigger::Choice(count))
    }

    fn new(trigger: Trigger) -> Self {
        Self {
            owner: Rc::downgrade(&current()),
            trigger,
            value: Rc::default(),
            ticket: None,
        }
    }

    pub fn delivered(&self) -> bool {
        self.value.get().is_some()
    }
}

impl Future for Wait {
    type Output = usize;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<usize> {
        let core = current_for(&self.owner);
        if let Some(value) = self.value.get() {
            return Poll::Ready(value);
        }
        let trigger = self.trigger;
        let ticket = *self.ticket.get_or_insert_with(|| {
            let ticket = core.next_ticket.get();
            core.next_ticket.set(ticket + 1);
            core.record(match trigger {
                Trigger::Timer(deadline) => Event::RegisteredTimer { ticket, deadline },
                Trigger::Choice(branches) => Event::RegisteredChoice { ticket, branches },
            });
            ticket
        });
        core.pending.borrow_mut().insert(
            ticket,
            Pending {
                task: core.running.get(),
                trigger,
                waker: cx.waker().clone(),
                value: self.value.clone(),
            },
        );
        Poll::Pending
    }
}

impl Drop for Wait {
    fn drop(&mut self) {
        if let Some(ticket) = self.ticket
            && let Some(core) = self.owner.upgrade()
            && core.pending.borrow_mut().remove(&ticket).is_some()
        {
            core.record(Event::Removed(ticket));
        }
    }
}
