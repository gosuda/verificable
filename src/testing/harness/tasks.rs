//! Runs overlapping calls of one async function. The recorded choices decide
//! the number of calls, where calls are dropped and which call runs next, so
//! one token repeats all of it.
use crate::{
    choices::{Order, Source},
    flavor,
    rt::{self, Failure, Input, Observed, Verdict},
};
use std::{
    cell::{Cell, RefCell},
    future::Future,
    ops::Range,
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
};

pub type Running = Pin<Box<dyn Future<Output = ()>>>;

/// The generated parts of one function: `S` holds the arguments that all
/// calls share, `V` the ones passed by value and `M` the mutable ones. `B`
/// holds copies of the shared ones that `ensures` compares.
pub struct Function<S: 'static, V: 'static, M: 'static, B: 'static> {
    pub shared: fn(&mut Source) -> S,
    pub own: fn(&mut Source) -> (V, M),
    pub show_shared: fn(&mut S) -> Input,
    pub show_own: fn(&mut (V, M)) -> Input,
    pub requires: Option<fn(&S, (V, M)) -> bool>,
    pub call: fn(Call<(V, M), B>, &'static S, V, &'static mut M) -> Running,
    pub invariant: Option<fn(&S, &M, &S, (V, M)) -> bool>,
    /// None if a call holds one of the locks. The values of a call say which
    /// of the shared objects it got for each argument.
    pub before: fn(&S, &(V, M)) -> Option<B>,
    /// Whether the locks that `requires` reads, and the ones that `ensures`
    /// reads inside `future(...)`, are free.
    pub before_free: fn(&S, &(V, M)) -> bool,
    pub after_free: fn(&S, &(V, M)) -> bool,
}

/// The first choice of an input: make one call, make calls that overlap, or
/// also drop calls while they wait.
#[derive(Clone, Copy, PartialEq)]
enum Method {
    Single,
    Overlap,
    Drop,
}

/// Where a call is dropped.
#[derive(Clone, Copy)]
struct Stop {
    /// Position of this choice among all choices.
    place: usize,
    /// The number of the wait, or 0 if the call runs to its end.
    wait: u64,
}

impl Method {
    fn draw(s: &mut Source) -> Self {
        match s.draw(2, |_, rng| rng.up_to(2)) {
            0 => Self::Single,
            1 => Self::Overlap,
            _ => Self::Drop,
        }
    }

    /// Draw the arguments of one to three calls. Each call has a flag first,
    /// so that removing its choices removes the call and leaves the others.
    fn calls<O>(self, s: &mut Source, own: impl Fn(&mut Source) -> O) -> Vec<(Stop, O)> {
        let (least, most) = match self {
            Self::Single => (1, 1),
            Self::Overlap => (2, 3),
            Self::Drop => (1, 3),
        };
        let mut calls = Vec::new();
        while calls.len() < most {
            let optional = calls.len() >= least;
            if most > 1 {
                let more = s.draw(1, |_, rng| u64::from(optional && rng.up_to(2) > 0));
                if optional && more == 0 {
                    break;
                }
            }
            let place = s.position();
            let wait = match self {
                // Only a run to the end shows how often a call waits.
                Self::Drop => s.draw(u64::MAX, |_, _| 0),
                _ => 0,
            };
            calls.push((Stop { place, wait }, own(s)));
        }
        calls
    }
}

struct Run {
    source: Source,
    /// Set while a contract or the setup runs. Other calls only continue if
    /// the current one waits for them.
    quiet: bool,
    /// A call whose future is not Send. Real calls would share one thread,
    /// so no other call can run until it reaches an await.
    pinned: Option<usize>,
    /// Decides which call continues, once the calls started.
    next: Option<Order>,
    order: Vec<usize>,
    begun: Vec<usize>,
    ended: Vec<usize>,
    /// The number of the wait at which each dropped call stopped.
    dropped: Vec<u64>,
    /// How often each call waited, with the place of its [`Stop`].
    waits: Vec<(usize, u64)>,
    /// Another call held a lock that `ensures` reads, so nobody knows
    /// whether it holds.
    unchecked: bool,
    local: bool,
    failure: Option<Failure>,
}

thread_local! {
    static RUN: RefCell<Option<Run>> = const { RefCell::new(None) };
}

fn with<T>(work: impl FnOnce(&mut Run) -> T) -> T {
    RUN.with_borrow_mut(|run| work(run.as_mut().expect("a running input")))
}

pub fn quiet(quiet: bool) -> bool {
    with(|run| std::mem::replace(&mut run.quiet, quiet))
}

/// Evaluate a contract without switching to another call.
fn contract<T>(check: impl FnOnce() -> T) -> Result<T, String> {
    let before = quiet(true);
    let result = rt::guard(check);
    quiet(before);
    result
}

/// Choose which of the `ready` tasks continues. Task 0 is the test itself.
/// None means that no call can continue.
pub fn pick(ready: &[usize], current: Option<usize>) -> Option<usize> {
    with(|run| {
        let at = |id: usize| ready.iter().position(|task| *task == id);
        let here = current.and_then(at);
        if here.is_some() && (run.quiet || std::thread::panicking()) {
            return here;
        }
        if let Some(call) = run.pinned {
            return at(call);
        }
        let id = |at: usize| Some(ready[at]).filter(|id| *id != 0);
        let here = here.and_then(id);
        let others: Vec<_> = (0..ready.len()).filter_map(id).collect();
        let others: Vec<_> = others.into_iter().filter(|id| Some(*id) != here).collect();
        if here.is_none() && others.is_empty() {
            return at(0);
        }
        let order = run.next.as_mut().expect("calls that started");
        let next = order.next(&mut run.source, here, &others);
        if run.order.last() != Some(&next) {
            run.order.push(next);
        }
        at(next)
    })
}

fn fail(kind: &'static str, message: String, result: Option<String>) {
    with(|run| {
        if run.failure.is_none() {
            run.failure = Some(Failure {
                kind,
                message,
                result,
                input: Input::new(),
                order: run.order.clone(),
                call: None,
            });
        }
    });
}

fn panicked(message: String) {
    // Shuttle panics when a call locks a mutex that it already holds.
    match message.starts_with("deadlock!") {
        true => fail(
            "deadlock",
            "a call waits for a lock that it holds itself".into(),
            None,
        ),
        false => fail("function_panicked", message, None),
    }
}

/// What the generated code of one call reports.
pub struct Call<O, B> {
    id: usize,
    again: Rc<dyn Fn() -> O>,
    /// The shared state when the call started.
    before: Rc<Cell<Option<B>>>,
    after_free: Box<dyn Fn() -> bool>,
}

impl<O, B> Call<O, B> {
    /// The call's own arguments, rebuilt from the same choices.
    pub fn again(&self) -> O {
        (self.again)()
    }

    pub fn start(&self, sent: bool) {
        with(|run| {
            run.local |= !sent;
            run.pinned = (!sent).then_some(self.id);
        });
    }

    pub fn ensures(&self, shown: Option<String>, check: impl FnOnce(&B) -> bool) {
        let Some(before) = self.before.take() else {
            return with(|run| run.unchecked = true);
        };
        // A contract can only try a lock. If another call holds it, a panic
        // says nothing about this call.
        let alone = with(|run| run.begun.len() == run.ended.len() + 1);
        let free = alone || contract(&self.after_free) == Ok(true);
        match contract(|| check(&before)) {
            Ok(true) => {}
            Ok(false) => fail("ensures_violated", String::new(), shown),
            Err(message) if free => fail("ensures_panicked", message, shown),
            Err(_) => with(|run| run.unchecked = true),
        }
    }
}

/// Tells whether a future is Send, whatever its type is.
pub struct Sent<'a, T>(pub &'a T);
impl<T: Send> Sent<'_, T> {
    pub fn sent(&self) -> bool {
        true
    }
}
pub trait Local {
    fn sent(&self) -> bool {
        false
    }
}
impl<T> Local for Sent<'_, T> {}

struct Task {
    id: usize,
    inner: Option<Running>,
    /// Whether the call can start in the current state. False for the first
    /// one skips `requires`, which already held for it.
    begin: Box<dyn Fn(bool) -> bool>,
    waits: u64,
    stop: Stop,
}

impl Task {
    fn end(&mut self) -> Poll<()> {
        with(|run| {
            run.ended.push(self.id);
            run.waits.push((self.stop.place, self.waits));
        });
        if let Some(inner) = self.inner.take()
            && let Err(message) = rt::guard(|| drop(inner))
        {
            panicked(format!("{message} while the call was dropped"));
        }
        with(|run| run.pinned = None);
        Poll::Ready(())
    }
}

impl Future for Task {
    type Output = ();

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let id = self.id;
        if !with(|run| run.begun.contains(&id)) {
            // The caller of a later call must meet `requires` at that time,
            // because another call may have changed the state.
            let later = with(|run| !run.begun.is_empty());
            if !(self.begin)(later) {
                self.inner = None;
                return Poll::Ready(());
            }
            with(|run| run.begun.push(id));
        }
        if with(|run| run.failure.is_some()) {
            return self.end();
        }
        if self.stop.wait > 0 && self.waits == self.stop.wait {
            with(|run| run.dropped.push(self.waits));
            return self.end();
        }
        with(|run| run.pinned = (run.local).then_some(id));
        let inner = self.inner.as_mut().expect("a call that has not ended");
        let polled = rt::guard(|| inner.as_mut().poll(cx));
        with(|run| run.pinned = None);
        match polled {
            Ok(Poll::Pending) => {
                self.waits += 1;
                if self.waits == self.stop.wait {
                    // Others can run before the drop, as with a real timeout.
                    cx.waker().wake_by_ref();
                }
                Poll::Pending
            }
            Ok(Poll::Ready(())) => self.end(),
            Err(message) => {
                panicked(message);
                self.end()
            }
        }
    }
}

/// Build and print every argument. Nothing here runs the function.
pub fn input<S, V, M, B>(s: &mut Source, f: &Function<S, V, M, B>) -> Input {
    let method = Method::draw(s);
    let mut shared = (f.shared)(s);
    let mut calls = method.calls(s, f.own);
    let mut input = (f.show_shared)(&mut shared);
    let several = calls.len() > 1;
    for (i, (stop, own)) in calls.iter_mut().enumerate() {
        let label = |name: &str| match several {
            true => format!("call {}: {name}", i + 1),
            false => name.to_owned(),
        };
        let shown = (f.show_own)(own);
        input.extend(shown.into_iter().map(|(name, value)| (label(&name), value)));
        if stop.wait > 0 {
            input.push((label("dropped"), format!("at wait {}", stop.wait)));
        }
    }
    // The user's Drop could use a lock, which only works during a run.
    std::mem::forget((shared, calls));
    input
}

pub fn run<S: 'static, V: 'static, M: 'static, B: 'static>(
    s: &mut Source,
    f: &'static Function<S, V, M, B>,
) -> Verdict {
    RUN.set(Some(Run {
        source: Source::replay(Vec::new()),
        quiet: true,
        pinned: None,
        next: None,
        order: Vec::new(),
        begun: Vec::new(),
        ended: Vec::new(),
        dropped: Vec::new(),
        waits: Vec::new(),
        unchecked: false,
        local: false,
        failure: None,
    }));
    let mut verdict = None;
    flavor::execute(Box::new(|| verdict = Some(calls(s, f))));
    let run = RUN.take().expect("a running input");
    let verdict = verdict.unwrap_or_else(|| {
        // The choices are still with the scheduler.
        *s = run.source;
        let waiting: Vec<_> = run.begun.iter().filter(|c| !run.ended.contains(c)).collect();
        let waiting: Vec<_> = waiting.iter().map(|call| call.to_string()).collect();
        let message = format!("every call that is left waits forever: {}", waiting.join(", "));
        Verdict::Fail(run.failure.unwrap_or(Failure {
            kind: "deadlock",
            message,
            input: Input::new(),
            result: None,
            order: run.order,
            call: None,
        }))
    });
    match verdict {
        Verdict::Fail(mut failure) => {
            failure.input = input(&mut Source::replay(s.choices()), f);
            if failure.order.len() < 2 {
                failure.order.clear();
            }
            Verdict::Fail(failure)
        }
        other => other,
    }
}

fn calls<S: 'static, V: 'static, M: 'static, B: 'static>(
    s: &mut Source,
    f: &'static Function<S, V, M, B>,
) -> Verdict {
    let method = Method::draw(s);
    let start = s.position();
    let shared = (f.shared)(s);
    let end = s.position();
    let positioned = |s: &mut Source| {
        let start = s.position();
        let own = (f.own)(s);
        (start..s.position(), own)
    };
    let calls = method.calls(s, positioned);
    let choices = Rc::new(s.choices());
    let again = |range: Range<usize>| {
        let choices = choices.clone();
        move || Source::replay(choices[range.clone()].to_vec())
    };
    let before = {
        let again = again(start..end);
        move || (f.shared)(&mut again())
    };

    let mut started = Vec::new();
    for (i, (stop, (range, (value, mutable)))) in calls.into_iter().enumerate() {
        let source = again(range);
        let again: Rc<dyn Fn() -> (V, M)> = Rc::new(move || (f.own)(&mut source()));
        if let Some(requires) = f.requires {
            match rt::guard(|| requires(&before(), again())) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(message) => {
                    fail("requires_panicked", message, None);
                    return with(|run| Verdict::Fail(run.failure.take().expect("a failure")));
                }
            }
        }
        started.push((i + 1, stop, again, value, mutable));
    }
    if started.len() < if method == Method::Overlap { 2 } else { 1 } {
        return Verdict::Filtered;
    }

    // The scheduler needs futures without lifetimes. The boxes outlive them,
    // because `drive` only returns after every call ended. If it never
    // returns, they leak together with the stacks that still use them.
    let shared = Box::into_raw(Box::new(shared));
    let live: &'static S = unsafe { &*shared };
    let mut kept = Vec::new();
    let mut tasks: Vec<Running> = Vec::new();
    for (id, stop, again, value, mutable) in started {
        let mutable = Box::into_raw(Box::new(mutable));
        let before = Rc::new(Cell::new(None));
        let own = again.clone();
        let call = Call {
            id,
            again: again.clone(),
            before: before.clone(),
            after_free: Box::new(move || (f.after_free)(live, &own())),
        };
        let inner = (f.call)(call, live, value, unsafe { &mut *mutable });
        kept.push((again.clone(), mutable));
        tasks.push(Box::pin(Task {
            id,
            inner: Some(inner),
            begin: Box::new(move |later| {
                if let Some(requires) = f.requires.filter(|_| later) {
                    match contract(|| requires(live, again())) {
                        Ok(true) => {}
                        Ok(false) => return false,
                        Err(message) => {
                            // Without the lock, nobody knows whether the
                            // caller could make this call now.
                            if contract(|| (f.before_free)(live, &again())) == Ok(true) {
                                fail("requires_panicked", message, None);
                            }
                            return false;
                        }
                    }
                }
                before.set(contract(|| (f.before)(live, &again())).ok().flatten());
                true
            }),
            waits: 0,
            stop,
        }));
    }
    let order = Order::new(s);
    with(|run| {
        run.next = Some(order);
        std::mem::swap(&mut run.source, s);
    });
    flavor::drive(tasks);
    quiet(true);
    with(|run| std::mem::swap(&mut run.source, s));

    if let Some(invariant) = f.invariant {
        for (again, mutable) in &kept {
            if with(|run| run.failure.is_some()) {
                break;
            }
            match contract(|| invariant(live, unsafe { &**mutable }, &before(), again())) {
                Ok(true) => {}
                Ok(false) => fail("invariant_violated", String::new(), None),
                Err(message) => fail("invariant_panicked", message, None),
            }
        }
    }
    let freed = rt::guard(|| {
        for (_, mutable) in kept {
            drop(unsafe { Box::from_raw(mutable) });
        }
        drop(unsafe { Box::from_raw(shared) });
    });
    if let Err(message) = freed {
        panicked(format!("{message} while the arguments were dropped"));
    }
    with(|run| {
        if let Some(failure) = run.failure.take() {
            return Verdict::Fail(failure);
        }
        let overlapped = (1..run.order.len()).any(|i| run.order[..i].contains(&run.order[i]));
        Verdict::Pass(Observed {
            idle: method == Method::Overlap && !overlapped
                || method == Method::Drop && run.dropped.is_empty(),
            unchecked: run.unchecked,
            order: overlapped.then(|| run.order.clone()),
            local: run.local,
            waits: match method == Method::Drop && run.dropped.is_empty() {
                true => std::mem::take(&mut run.waits),
                false => Vec::new(),
            },
            dropped: std::mem::take(&mut run.dropped),
        })
    })
}
