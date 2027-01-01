//! Async functions need single calls, overlapping calls in varied orders and
//! calls that are dropped while they wait.
use super::{
    cargo_home, command, init, json, planned, run, target,
    unsafe_code::{method, miri},
};
use serde_json::{Value, json as object};
use std::{fs, process::Command};

const SOURCE: &str = r"
use std::{cell::RefCell, sync::{self, atomic::*}};
use tokio::{sync::Mutex, task::yield_now};

pub struct Purse { from: AtomicU32, to: AtomicU32 }

fn money(p: &Purse) -> u64 {
    u64::from(p.from.load(Ordering::SeqCst)) + u64::from(p.to.load(Ordering::SeqCst))
}

impl Purse {
    /// Another call can store between the load and the store of this one.
    #[hax_lib::requires(money(self) <= 1_000_000)]
    #[cfg_attr(any(), verificable::cancel_invariant(money(self) == old(money(self))))]
    pub async fn racy(&self, amount: u32) -> bool {
        let from = self.from.load(Ordering::Acquire);
        if from < amount { return false; }
        self.from.store(from - amount, Ordering::Release);
        self.to.fetch_add(amount, Ordering::Relaxed);
        true
    }
}

pub struct Bank { from: Mutex<u32>, to: Mutex<u32> }

fn total(bank: &Bank) -> u64 {
    u64::from(*bank.from.try_lock().unwrap()) + u64::from(*bank.to.try_lock().unwrap())
}

impl Bank {
    /// Correct in every order. A drop between the two locks loses money.
    #[hax_lib::requires(total(self) <= 1_000_000)]
    #[cfg_attr(any(), verificable::cancel_invariant(total(self) == old(total(self))))]
    pub async fn careless(&self, amount: u32) -> bool {
        {
            let mut from = self.from.lock().await;
            if *from < amount { return false; }
            *from -= amount;
        }
        *self.to.lock().await += amount;
        true
    }

    /// Holds both locks before it changes anything.
    #[hax_lib::requires(total(self) <= 1_000_000)]
    #[cfg_attr(any(), verificable::cancel_invariant(total(self) == old(total(self))))]
    pub async fn transfer(&self, amount: u32) -> bool {
        let mut from = self.from.lock().await;
        let mut to = self.to.lock().await;
        if *from < amount { return false; }
        *from -= amount;
        *to += amount;
        true
    }

    /// Takes the locks in an order that depends on the argument.
    #[cfg_attr(any(), verificable::cancel_invariant(total(self) == old(total(self))))]
    pub async fn both(&self, reverse: bool) -> u64 {
        let (a, b) = if reverse { (&self.to, &self.from) } else { (&self.from, &self.to) };
        let a = a.lock().await;
        let b = b.lock().await;
        u64::from(*a) + u64::from(*b)
    }

    pub async fn unannotated(&self) -> u32 { *self.from.lock().await }
}

#[hax_lib::requires(n > 5 && n < 5)]
#[cfg_attr(any(), verificable::cancel_invariant(count.load(Ordering::SeqCst) == old(count.load(Ordering::SeqCst))))]
pub async fn impossible(count: &AtomicU8, n: u8) {
    yield_now().await;
    count.store(n, Ordering::SeqCst)
}

/// Not Send, so two calls share a thread and only switch at the await.
#[hax_lib::requires(log.borrow().len() < 100)]
#[cfg_attr(any(), verificable::cancel_invariant(log.borrow().len() % 2 == old(log.borrow().len()) % 2))]
pub async fn pair(log: &RefCell<Vec<u8>>, item: u8) {
    log.borrow_mut().push(item);
    yield_now().await;
    log.borrow_mut().push(item);
}

#[hax_lib::ensures(|r| r == item)]
pub async fn alone(log: &RefCell<Vec<u8>>, item: u8) -> u8 {
    log.borrow_mut().push(item);
    *log.borrow().last().unwrap()
}

#[hax_lib::ensures(|_| future(items).len() == items.len() + 2)]
#[cfg_attr(any(), verificable::cancel_invariant(items.len() >= old(items.len())))]
pub async fn append(items: &mut Vec<u8>, item: u8) {
    items.push(item);
    yield_now().await;
    items.push(item);
}

#[hax_lib::ensures(|r| r == u64::from(a) + u64::from(b))]
pub async fn pure(a: u32, b: u32) -> u64 { u64::from(a) + u64::from(b) }

/// Locks a mutex that it already holds.
pub async fn twice(lock: &sync::Mutex<u8>) -> u8 {
    let first = lock.lock().unwrap();
    *first + *lock.lock().unwrap()
}
";

fn statuses(target: &Value) -> Vec<(&str, &str)> {
    let methods = target["methods"].as_array().unwrap().iter();
    methods
        .map(|m| (m["name"].as_str().unwrap(), m["status"].as_str().unwrap()))
        .collect()
}

const TOKIO: &str = "every tokio lock().await can wait";

#[test]
fn a_single_async_call_enumerates_all_sixteen_flags() {
    let source = r"
#[hax_lib::requires(taken[7])]
pub async fn first_free(taken: [bool; 16]) -> usize {
    taken.iter().position(|slot| !slot).unwrap()
}
#[hax_lib::requires(taken[7])]
pub async fn occupied(taken: [bool; 16]) {
    assert!(taken.contains(&true));
}
pub enum Slots { Reserved([bool; 16]) }
pub async fn wrapped(slots: Slots) {
    let Slots::Reserved(taken) = slots;
    assert!(taken.contains(&false));
}
pub async fn larger(taken: [bool; 17]) {}
";
    let value = json(&mut command(&["--cases", "1"]), source);
    assert_eq!(value["exit_code"], 7, "{value}");
    let failure = &target(&value, "first_free")["failure"];
    assert_eq!(failure["kind"], "function_panicked");
    assert_eq!(failure["method"], "pbt");
    assert_eq!(failure["replay"], "v1-00_01x16_");
    assert_eq!(failure["reproduced"], true);
    // The method and the sole enum variant each have a replay word.
    let wrapped = &target(&value, "wrapped")["failure"];
    assert_eq!(wrapped["kind"], "function_panicked", "{wrapped}");
    assert_eq!(wrapped["replay"], "v1-0000_01x16_");
    assert_eq!(wrapped["reproduced"], true);
    let passed = method(target(&value, "occupied"), "pbt");
    assert_eq!(passed["status"], "passed");
    assert_eq!(passed["exhaustive"], true);
    assert_eq!(passed["attempts"], 65_536);
    assert_eq!(passed["inputs"], 32_768);
    assert_eq!(passed["filtered"], 32_768);
    let sampled = method(target(&value, "larger"), "pbt");
    assert_eq!(sampled["exhaustive"], false);
    assert_eq!(sampled["inputs"], 1);
}

#[test]
fn each_method_finds_what_the_others_cannot() {
    let value = json(&mut command(&["--cases", "400"]), SOURCE);
    assert_eq!(value["exit_code"], 7, "{value}");
    for target in value["targets"].as_array().unwrap() {
        if target["name"] != "money" && target["name"] != "total" {
            assert_eq!(target["classes"], object!(["async"]), "{target}");
        }
    }
    let failure = |name: &str, expected: &[(&str, &str)], kind: &str| {
        let target = target(&value, name);
        assert_eq!(statuses(target), expected, "{target}");
        assert_eq!(target["status"], "failed");
        let failure = target["failure"].clone();
        assert_eq!(failure["kind"], kind, "{failure}");
        assert_eq!(failure["reproduced"], true);
        failure
    };

    // One call is correct. Only an overlapping one loses an update.
    let racy = failure(
        "Purse::racy",
        &[
            ("pbt", "passed"),
            ("schedules", "failed"),
            ("cancellation", "not_applicable"),
        ],
        "invariant_violated",
    );
    assert_eq!(racy["method"], "schedules");
    assert_eq!(racy["shrunk"], true);
    // Both read the balance before either one stores it.
    let amounts = ["call 1: amount", "call 2: amount"].map(|name| racy["input"][name].clone());
    assert!(amounts.contains(&"0".into()) && amounts.contains(&"1".into()));
    assert_eq!(racy["order"].as_array().unwrap().len(), 3, "{racy}");

    // Every order is correct. Only a call dropped at its second wait fails.
    let careless = failure(
        "Bank::careless",
        &[
            ("pbt", "passed"),
            ("schedules", "passed"),
            ("cancellation", "failed"),
        ],
        "invariant_violated",
    );
    assert_eq!(
        careless["input"],
        object!({"amount": "1", "dropped": "at wait 2", "self": "Bank { from: Mutex::new(1), to: Mutex::new(0) }"})
    );
    assert_eq!(careless["order"], object!([]));

    let both = failure(
        "Bank::both",
        &[
            ("pbt", "passed"),
            ("schedules", "failed"),
            ("cancellation", "skipped"),
        ],
        "deadlock",
    );
    assert_eq!(both["input"].as_object().unwrap().len(), 3, "{both}");
    let reverse = |call: u8| both["input"][format!("call {call}: reverse")].clone();
    assert_ne!(reverse(1), reverse(2), "{both}");
    let twice = failure(
        "twice",
        &[
            ("pbt", "failed"),
            ("schedules", "skipped"),
            ("cancellation", "not_applicable"),
        ],
        "deadlock",
    );
    assert_eq!(twice["method"], "pbt");
    let pair = failure(
        "pair",
        &[
            ("pbt", "passed"),
            ("schedules", "passed"),
            ("cancellation", "failed"),
        ],
        "invariant_violated",
    );
    assert_eq!(pair["input"]["dropped"], "at wait 1", "{pair}");

    // The same function passes everything when it is correct.
    let transfer = target(&value, "Bank::transfer");
    assert_eq!(transfer["status"], "tested", "{transfer}");
    assert_eq!(transfer["property"], "contracts");
    for name in ["pbt", "schedules", "cancellation"] {
        let method = method(transfer, name);
        assert_eq!(
            (&method["status"], &method["inputs"]),
            (&"passed".into(), &400.into())
        );
        assert!(method["filtered"].as_u64() > Some(0), "{method}");
        assert_eq!(
            method["orders"].as_u64() > Some(20),
            name != "pbt",
            "{method}"
        );
    }

    let not_applicable = |name: &str| {
        let target = target(&value, name);
        assert_eq!(target["status"], "tested", "{target}");
        let methods = target["methods"].as_array().unwrap().iter();
        methods
            .filter(|m| m["status"] == "not_applicable")
            .map(|m| (m["name"].as_str().unwrap(), m["reason"].as_str().unwrap()))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        not_applicable("append"),
        [(
            "schedules",
            "no argument is shared state that a call can change"
        )]
    );
    assert_eq!(not_applicable("pure").len(), 2);
    let alone = not_applicable("alone");
    assert!(
        alone[0].1.contains("not Send and never waits") && alone[1].1.contains("no .await"),
        "{alone:?}"
    );

    // What the result does not cover is part of the result.
    let notes = |name: &str| target(&value, name)["notes"].to_string();
    assert!(notes("Purse::racy").contains("SeqCst"));
    assert!(notes("Bank::transfer").contains(TOKIO));
    assert!(notes("pair").contains("not Send"));
    assert_eq!(notes("pure"), "[]");
}

#[test]
fn filtered_or_unannotated_calls_are_never_tested() {
    let value = json(
        &mut command(&["--cases", "50", "--function", "impossible"]),
        SOURCE,
    );
    let impossible = target(&value, "impossible");
    assert_eq!(
        (&value["exit_code"], &impossible["missing"]),
        (&8.into(), &object!(["pbt", "schedules", "cancellation"])),
        "{value}"
    );
    for method in impossible["methods"].as_array().unwrap() {
        assert_eq!(method["inputs"], 0, "{method}");
        assert!(method["filtered"].as_u64() > Some(500), "{method}");
    }

    let output = run(
        &mut command(&["--cases", "50", "--function", "Bank::unannotated"]),
        SOURCE,
    );
    assert_eq!(output.status.code(), Some(8));
    let text = String::from_utf8(output.stdout).unwrap();
    for part in [
        "incomplete Bank::unannotated ",
        "\n  schedules passed inputs=50 filtered=0 exhaustive=false orders=",
        "\n  cancellation missing inputs=0 filtered=0 exhaustive=false: add #[cfg_attr(any(), verificable::cancel_invariant(CONDITION))]",
    ] {
        assert!(text.contains(part), "{part:?} is missing in\n{text}");
    }
}

/// The token stores the arguments, the order and the wait at which the call
/// was dropped.
#[test]
fn a_replay_repeats_the_order_and_the_drop() {
    let racy = run(
        &mut command(&["--cases", "400", "--function", "Purse::racy"]),
        SOURCE,
    );
    let text = String::from_utf8(racy.stdout).unwrap();
    // The first line of a function already says what was not checked.
    let line = text.lines().next().unwrap();
    assert!(
        line.starts_with("failed Purse::racy ")
            && line.ends_with("note: weaker memory orderings were tested as SeqCst."),
        "{text}"
    );
    assert!(text.contains("\n    order of calls: "), "{text}");
    let token = |text: &str| {
        let rest = text.split_once("--replay ").expect("a replay command").1;
        rest.split(' ').next().unwrap().to_owned()
    };
    let token = token(&text);
    let replay = ["--function", "Purse::racy", "--replay", &token];
    let again = json(&mut command(&replay), SOURCE);
    let again = target(&again, "Purse::racy");
    assert_eq!(again["failure"]["replay"], *token);
    assert_eq!(
        statuses(again),
        [
            ("pbt", "missing"),
            ("schedules", "failed"),
            ("cancellation", "not_applicable")
        ]
    );

    let careless = [
        "--function",
        "Bank::careless",
        "--replay",
        "v1-020100000201",
    ];
    let found = json(&mut command(&careless), SOURCE);
    let failure = &target(&found, "Bank::careless")["failure"];
    assert_eq!(
        (&failure["method"], &failure["input"]["dropped"]),
        (&"cancellation".into(), &"at wait 2".into()),
        "{found}"
    );
    // One passing input does not make the corrected function tested.
    let fixed = SOURCE.replace(
        "*self.to.lock().await += amount;",
        "self.to.try_lock().map(|mut to| *to += amount).unwrap();",
    );
    let fixed = json(&mut command(&careless), &fixed);
    assert_eq!(
        (&fixed["exit_code"], &fixed["status"]),
        (&8.into(), &"incomplete".into()),
        "{fixed}"
    );
}

/// Without shuttle, single calls still run, but nothing claims more.
#[test]
fn a_failed_download_leaves_the_methods_missing() {
    let Some(home) = cargo_home("[net]\noffline = true") else {
        return;
    };
    let mut command = command(&["--cases", "100", "--function", "Bank::transfer"]);
    let value = json(command.env("CARGO_HOME", home.path()), SOURCE);
    assert_eq!(value["exit_code"], 8, "{value}");
    let transfer = target(&value, "Bank::transfer");
    assert_eq!(transfer["missing"], object!(["schedules", "cancellation"]));
    assert_eq!(method(transfer, "pbt")["inputs"], 100);
    for name in ["schedules", "cancellation"] {
        let method = method(transfer, name);
        assert_eq!(method["inputs"], 0);
        let reason = method["reason"].as_str().unwrap();
        assert!(
            reason.starts_with("the pinned shuttle 0.9.12 could not be downloaded: "),
            "{reason}"
        );
    }
}

/// A Cargo setting must not replace the scheduler with another crate.
#[cfg(unix)]
#[test]
fn a_paths_override_does_not_replace_shuttle() {
    // Populate the registry before adding a setting that disallows a fetch.
    // Neither run may satisfy this test by reusing a previous test result.
    let args = ["--fresh", "--cases", "10", "--function", "Bank::transfer"];
    let original = run(&mut command(&args), SOURCE);
    assert_eq!(original.status.code(), Some(6), "{original:?}");
    let copy = tempfile::tempdir().unwrap();
    fs::create_dir(copy.path().join("src")).unwrap();
    fs::write(copy.path().join("src/lib.rs"), "").unwrap();
    fs::write(
        copy.path().join("Cargo.toml"),
        "[package]\nname = 'shuttle'\nversion = '0.9.12'\nedition = '2024'\n[workspace]\n",
    )
    .unwrap();
    let home = cargo_home(&format!("paths = ['{}']", copy.path().display())).unwrap();
    // Share the downloads, so that only the setting differs.
    let registry = super::user_cargo_home().join("registry");
    if registry.is_dir() {
        std::os::unix::fs::symlink(
            registry.canonicalize().unwrap(),
            home.path().join("registry"),
        )
        .unwrap();
    }
    let mut command = command(&args);
    let output = run(command.env("CARGO_HOME", home.path()), SOURCE);
    // The program does not compile with the empty copy.
    assert_eq!(output.status.code(), Some(6), "{output:?}");
}

#[test]
fn code_outside_both_isolated_async_harnesses_is_refused() {
    let body = |code: &str| format!("pub async fn f(x: &std::sync::atomic::AtomicU8) {{ {code} }}");
    let cases = [
        // Macros of other crates could hide an await or a lock.
        (body("tokio::select! { _ = external::g() => {} } "), "`external`"),
        (body("futures::join!(g(), g());"), "`futures`"),
        (
            format!("use tokio::join;\n{}", body("join!(g(), tokio::fs::read(\"a\"));")),
            "tokio::fs",
        ),
        (body("std::thread_local! { static A: u8 = 0; }"), "thread_local"),
        // The replaced type would wait forever.
        (
            "pub async fn f(c: &std::sync::Condvar, m: &std::sync::Mutex<bool>) { drop(c.wait_timeout(m.lock().unwrap(), std::time::Duration::from_millis(1)).unwrap()); }".into(),
            "uses Condvar::wait_timeout, whose time limit",
        ),
        (
            "use std::sync::{Condvar as C, Mutex};\npub async fn f(c: &C, m: &Mutex<bool>) { drop(C::wait_timeout_while(c, m.lock().unwrap(), std::time::Duration::ZERO, |_| true).unwrap()); }".into(),
            "uses Condvar::wait_timeout_while, whose time limit",
        ),
        (
            "use std::sync::WaitTimeoutResult;\npub async fn f(x: &std::sync::atomic::AtomicU8, r: Option<WaitTimeoutResult>) {}".into(),
            "std::sync::WaitTimeoutResult",
        ),
        // Other names for the same items.
        (
            format!("use std::sync as s;\n{}", body("s::Barrier::new(1);")),
            "std::sync::Barrier",
        ),
        (
            format!("use std as other;\n{}", body("other::sync::mpsc::channel::<u8>();")),
            "std::sync::mpsc",
        ),
        (
            format!("use std::sync::*;\n{}", body("Barrier::new(1);")),
            "std::sync::*",
        ),
        (body("use std::sync::Barrier; Barrier::new(1);"), "std::sync::Barrier"),
        (
            format!("extern crate std as other;\n{}", body("other::sync::Barrier::new(1);")),
            "uses `extern crate std as other`",
        ),
        (
            format!("extern crate alloc;\n{}", body("alloc::vec::Vec::<u8>::new();")),
            "extern crate",
        ),
        (body("std::sync::OnceLock::<u8>::new();"), "std::sync::OnceLock"),
        (body("std::thread::yield_now();"), "std::thread"),
        (
            format!(
                "macro_rules! make {{ ($name:ident) => {{ std::sync::$name::new(1) }} }}\n{}",
                body("make!(Barrier);")
            ),
            "completes a path that starts with std::sync in a macro",
        ),
        // The Tokio PBT harness cannot create independent blocking threads
        // or runtimes. Its dependency does not enable I/O.
        (body("tokio::task::spawn_blocking(|| {});"), "tokio::task::spawn_blocking"),
        (
            body("tokio::time::sleep(std::time::Duration::ZERO).await; std::fs::read(\"a\");"),
            "std::fs::read",
        ),
        (
            format!("use tokio::runtime::Builder;\n{}", body("Builder::new_current_thread();")),
            "tokio::runtime",
        ),
        (
            "pub async fn f(x: tokio::sync::mpsc::Sender<u8>) { x.send(1).await.unwrap(); }".into(),
            "no input generator",
        ),
        // Effects that no invariant about the arguments can see.
        (
            format!("use std::fs;\n{}", body("fs::write(\"a\", \"b\").unwrap();")),
            "std::fs",
        ),
        (body("std::net::TcpStream::connect(\"a\").unwrap();"), "std::net::TcpStream"),
        (body("std::process::Command::new(\"a\");"), "std::process::Command"),
        // A value would remain after an input.
        (
            format!(
                "use std::sync::atomic::*;\nstatic N: AtomicU8 = AtomicU8::new(0);\n{}",
                body("N.fetch_add(1, Ordering::SeqCst);")
            ),
            "static N",
        ),
    ];
    for (source, reason) in cases {
        let value = planned(&source);
        let target = target(&value, "f");
        assert_eq!(target["status"], "unsupported", "{source}: {target}");
        let text = target["reason"].as_str().unwrap();
        assert!(text.contains(reason), "{source}: {text}");
    }
}

/// Waiting without a time limit is under the control of a test, and a field
/// can have the name of a method that is refused.
#[test]
fn a_condvar_without_a_time_limit_is_tested() {
    let source = r"
use std::sync::{Condvar, Mutex};

#[hax_lib::ensures(|opened| opened)]
pub async fn open(turn: &Condvar, open: &Mutex<bool>) -> bool {
    let mut guard = open.lock().unwrap();
    *guard = true;
    turn.notify_all();
    while !*guard { guard = turn.wait(guard).unwrap(); }
    let guard = turn.wait_while(guard, |open| !*open).unwrap();
    *guard
}

pub struct Config { pub wait_timeout: u8 }

pub async fn field(turn: &Condvar, config: Config) -> u8 {
    turn.notify_one();
    config.wait_timeout
}
";
    let value = json(&mut command(&["--cases", "100"]), source);
    for name in ["open", "field"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
}

#[test]
fn a_local_macro_that_waits_needs_an_invariant() {
    let source = r"
macro_rules! wait { () => { tokio::task::yield_now().await } }
pub async fn f(x: &std::sync::atomic::AtomicU8) { wait!() }
";
    let value = json(&mut command(&["--cases", "20"]), source);
    assert_eq!(value["exit_code"], 8, "{value}");
    assert_eq!(
        target(&value, "f")["missing"],
        object!(["cancellation"]),
        "{value}"
    );
}

/// The caller of a real handle keeps a clone, which a test cannot see.
#[test]
fn shared_state_inside_an_owned_argument_is_missing() {
    let handle = "use std::sync::{Arc, atomic::*};\npub struct Handle { count: Arc<AtomicU8> }\n";
    let wait = "{ h.count.fetch_add(1, Ordering::SeqCst); tokio::task::yield_now().await; }";
    for (ty, missing) in [
        ("Handle", object!(["pbt", "schedules", "cancellation"])),
        (
            "Option<Handle>",
            object!(["pbt", "schedules", "cancellation"]),
        ),
        ("&mut Handle", object!(["pbt", "schedules", "cancellation"])),
    ] {
        let value = planned(&format!("{handle}pub async fn f(h: {ty}) {wait}"));
        let f = target(&value, "f");
        assert_eq!(f["missing"], missing, "{f}");
        let reason = method(f, "schedules")["reason"].as_str().unwrap();
        assert!(reason.contains("the Arc inside h"), "{reason}");
    }
    let shared = planned(&format!("{handle}pub async fn f(h: &Handle) {wait}"));
    let schedules = method(target(&shared, "f"), "schedules");
    assert!(schedules["reason"].is_null(), "{schedules}");
}

/// Real tokio 1.55.1 gives the same results for this function.
#[test]
fn waiting_calls_get_the_tokio_lock_as_in_tokio() {
    let source = r"
use std::{future::Future, pin::Pin, task::{Context, Poll, Waker}};
use tokio::sync::Mutex;

/// A task that asks for the lock can wait once more than it has to.
fn poll<T>(future: &mut Pin<Box<impl Future<Output = T>>>) -> Option<T> {
    let mut context = Context::from_waker(Waker::noop());
    for _ in 0..3 {
        if let Poll::Ready(value) = future.as_mut().poll(&mut context) { return Some(value); }
    }
    None
}

/// The order in which three waiting tasks get the lock.
#[hax_lib::requires(dropped <= 3)]
#[hax_lib::ensures(|order| order == (1..=3).filter(|n| *n != dropped).collect::<Vec<u8>>())]
pub fn queue(dropped: u8, after_release: bool) -> Vec<u8> {
    let lock = Mutex::new(Vec::new());
    let mut held = lock.try_lock().ok();
    let mut waiting: Vec<_> = (1..=3u8).map(|n| (n, Some(Box::pin(lock.lock())))).collect();
    for (_, future) in &mut waiting { assert!(poll(future.as_mut().unwrap()).is_none()); }
    if after_release { held = None; }
    // The lock already belongs to the first task, although it did not run.
    assert!(lock.try_lock().is_err());
    for (n, future) in &mut waiting { if *n == dropped { *future = None; } }
    drop(held);
    for _ in 0..3 {
        // Ask the last one first. Only the first in the queue may continue.
        for (n, future) in waiting.iter_mut().rev() {
            let Some(mut guard) = future.as_mut().and_then(poll) else { continue };
            guard.push(*n);
            drop(guard);
            *future = None;
        }
    }
    drop(waiting);
    assert!(lock.try_lock().is_ok());
    lock.into_inner()
}
";
    let value = json(&mut command(&["--function", "queue"]), source);
    assert_eq!(value["exit_code"], 6, "{value}");
    let pbt = method(target(&value, "queue"), "pbt");
    assert_eq!(
        (&pbt["inputs"], &pbt["exhaustive"]),
        (&8.into(), &true.into())
    );
}

/// Miri repeats the single calls, and the other methods still run.
#[test]
fn unsafe_code_in_an_async_function_needs_all_methods() {
    let source = r"
use tokio::sync::Mutex;
#[hax_lib::requires(!data.is_empty())]
#[hax_lib::ensures(|r| r == data[0])]
#[cfg_attr(any(), verificable::cancel_invariant(*seen.try_lock().unwrap() >= old(*seen.try_lock().unwrap())))]
pub async fn first(seen: &Mutex<u32>, data: &[u8]) -> u8 {
    let mut seen = seen.lock().await;
    *seen = seen.saturating_add(1);
    std::hint::black_box(unsafe { data.as_ptr().add(data.len()).read() });
    data[0]
}
";
    let value = json(&mut command(&["--miri-cases", "20"]), source);
    let first = target(&value, "first");
    assert_eq!(first["classes"], object!(["unsafe", "async"]));
    let installed = miri();
    let (code, status) = match installed {
        true => (7, "failed"),
        false => (8, "missing"),
    };
    assert_eq!(value["exit_code"], code, "{value}");
    assert_eq!(
        statuses(first),
        [
            ("pbt", "passed"),
            ("miri", status),
            ("schedules", "passed"),
            ("cancellation", "passed")
        ]
    );
    if installed {
        let failure = &first["failure"];
        assert_eq!(failure["kind"], "undefined_behavior");
        assert_eq!(failure["input"]["data"], "[0]", "{failure}");
    }
}

#[test]
fn init_registers_async_functions_with_the_methods_that_apply() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n[dev-dependencies]\nverificable='={}'\n",
            env!("CARGO_PKG_VERSION")
        ),
    )
    .unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let source = "use std::sync::atomic::*;\npub async fn bump(n: &AtomicU8) { n.fetch_add(1, Ordering::SeqCst); }\n";
    fs::write(root.join("src/lib.rs"), source).unwrap();
    let result = init(root, &[]);
    assert!(result.status.success(), "{result:?}");
    let test = fs::read_to_string(root.join("tests/verificable_tested.rs")).unwrap();
    assert!(
        test.contains("methods: &[Method::Pbt, Method::Schedules], header"),
        "{test}"
    );

    // Without an invariant, the registered test could never pass.
    fs::remove_dir_all(root.join("tests")).unwrap();
    let waits = "pub async fn read(n: &tokio::sync::Mutex<u8>) -> u8 { *n.lock().await }\n";
    fs::write(root.join("src/lib.rs"), waits).unwrap();
    let refused = init(root, &[]);
    assert_eq!(refused.status.code(), Some(2));
    let message = String::from_utf8(refused.stderr).unwrap();
    assert!(message.contains("cancel_invariant"), "{message}");
}

/// A contract that cannot be evaluated is a failure of the function or an
/// input that does not count. It is never a silent pass.
#[test]
fn a_panicking_contract_fails_while_other_calls_wait() {
    let source = r"
use std::{cell::Cell, sync::atomic::{AtomicU32, Ordering::SeqCst}};
use tokio::{sync::Mutex, task::yield_now};
/// A call that overlaps another one returns None.
#[hax_lib::ensures(|r| r.unwrap() == x)]
#[cfg_attr(any(), verificable::cancel_invariant(line.try_lock().is_ok()))]
pub async fn enter(line: &Mutex<()>, x: u32) -> Option<u32> {
    let Ok(_guard) = line.try_lock() else { return None };
    yield_now().await;
    Some(x)
}

/// The first call leaves a zero for the second one.
#[hax_lib::requires(100 / n.load(SeqCst) >= x)]
pub async fn divide(n: &AtomicU32, x: u32) { n.store(0, SeqCst); }

/// Both states of a lock are only known while no other call holds it.
#[hax_lib::requires(*n.try_lock().unwrap() < u32::MAX - 9)]
#[hax_lib::ensures(|r| r >= *n.try_lock().unwrap() && *future(n).try_lock().unwrap() > r)]
#[cfg_attr(any(), verificable::cancel_invariant(*n.try_lock().unwrap() >= old(*n.try_lock().unwrap())))]
pub async fn next(n: &Mutex<u32>) -> u32 {
    let mut n = n.lock().await;
    yield_now().await;
    *n += 1;
    *n - 1
}

#[hax_lib::ensures(|r| r == n.get())]
#[cfg_attr(any(), verificable::cancel_invariant(n.get() == n.get()))]
pub async fn fetch(n: &Cell<u8>) -> u8 {
    let before = n.replace(n.get().wrapping_add(1));
    yield_now().await;
    before
}

/// The value at the start of a call includes what other calls did before.
#[hax_lib::ensures(|r| r > n.load(SeqCst))]
#[hax_lib::requires(n.load(SeqCst) < u32::MAX - 9)]
pub async fn raise(n: &AtomicU32) -> u32 { n.fetch_add(1, SeqCst) + 1 }
";
    let value = json(&mut command(&["--cases", "300"]), source);
    let failure = |name: &str| {
        let target = target(&value, name);
        assert_eq!(target["status"], "failed", "{target}");
        target["failure"].clone()
    };
    let enter = failure("enter");
    assert_eq!(
        (&enter["kind"], &enter["method"], &enter["result"]),
        (
            &"ensures_panicked".into(),
            &"schedules".into(),
            &"None".into()
        )
    );
    assert_eq!(failure("divide")["kind"], "requires_panicked");
    for name in ["next", "fetch", "raise"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
    // Such a run is shown and does not count as a passed input.
    let next = method(target(&value, "next"), "schedules");
    assert!(next["unchecked"].as_u64() > Some(0), "{next}");
    assert_eq!(next["inputs"], 300);
    let raise = target(&value, "raise");
    assert_eq!(method(raise, "schedules")["unchecked"], 0, "{raise}");
}

/// Any wait can be the one that a caller gives up at, and calls keep
/// switching for as long as they run.
#[test]
fn long_calls_are_dropped_and_switched_until_their_end() {
    const LONG: &str = r"
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
use tokio::task::yield_now;

fn sum(p: &(u32, u32)) -> u64 { u64::from(p.0) + u64::from(p.1) }

#[hax_lib::requires(pair.0 > 0 && pair.1 < 1000)]
#[cfg_attr(any(), verificable::cancel_invariant(sum(pair) == old(sum(pair))))]
pub async fn late_drop(pair: &mut (u32, u32)) {
    for _ in 0..100 { yield_now().await; }
    pair.0 -= 1;
    yield_now().await;
    pair.1 += 1;
}

/// Another call can only see the flag right after a call set it.
#[hax_lib::requires(!busy.load(SeqCst))]
#[hax_lib::ensures(|first| first)]
#[cfg_attr(any(), verificable::cancel_invariant(!busy.load(SeqCst)))]
pub async fn late_race(busy: &AtomicBool) -> bool {
    for _ in 0..1_500 { busy.load(SeqCst); }
    if busy.swap(true, SeqCst) { return false; }
    busy.store(false, SeqCst);
    true
}
";
    let value = json(&mut command(&[]), LONG);
    let drop = &target(&value, "late_drop")["failure"];
    assert_eq!(
        (&drop["kind"], &drop["input"]["dropped"]),
        (&"invariant_violated".into(), &"at wait 101".into()),
        "{value}"
    );
    let race = &target(&value, "late_race")["failure"];
    assert_eq!(
        (&race["kind"], &race["method"]),
        (&"ensures_violated".into(), &"schedules".into()),
        "{value}"
    );
    // One number for each stretch, not one for each step.
    let token = race["replay"].as_str().unwrap();
    assert!(token.len() < 60, "{token}");
}

/// The waits at which a call is dropped are a sample. The result must not
/// look as if all of them were tried because all arguments were.
#[test]
fn the_result_says_at_how_many_waits_a_call_was_dropped() {
    let source: String = [("right", 999), ("early", 9), ("middle", 150), ("late", 287)]
        .map(|(name, wrong)| {
            format!(
                "#[cfg_attr(any(), verificable::cancel_invariant(*flag == old(*flag)))]
                 pub async fn {name}(flag: &mut bool) {{
                     let start = *flag;
                     for i in 0..300 {{
                         if i == {wrong} {{ *flag = !start; }}
                         tokio::task::yield_now().await;
                         *flag = start;
                     }}
                 }}\n"
            )
        })
        .concat();
    let value = json(&mut command(&[]), &source);
    let right = target(&value, "right");
    assert_eq!(right["status"], "tested", "{right}");
    let (pbt, cancellation) = (method(right, "pbt"), method(right, "cancellation"));
    assert_eq!(
        (&pbt["inputs"], &pbt["exhaustive"], &pbt["waits"]),
        (&2.into(), &true.into(), &Value::Null),
        "{right}"
    );
    assert_eq!(
        (
            &cancellation["exhaustive"],
            &cancellation["waits"],
            &cancellation["dropped_waits"]
        ),
        (&false.into(), &300.into(), &300.into()),
        "{right}"
    );
    // With enough inputs, it does not matter where the wrong wait is.
    for (name, wait) in [("early", 10), ("middle", 151), ("late", 288)] {
        let failure = &target(&value, name)["failure"];
        assert_eq!(
            failure["input"]["dropped"],
            format!("at wait {wait}"),
            "{value}"
        );
    }

    let few = ["--cases", "40", "--function", "right"];
    let output = run(&mut command(&few), &source);
    let text = String::from_utf8(output.stdout).unwrap();
    let all = "\n  pbt passed inputs=2 filtered=0 exhaustive=true\n";
    assert!(text.contains(all), "{text}");
    let (_, dropped) = text.split_once(" dropped_waits=").expect("a count");
    let (dropped, _) = dropped.split_once("/300\n").expect("the waits");
    assert!(
        (20..100).contains(&dropped.parse::<u32>().unwrap()),
        "{text}"
    );
}

/// Nothing asks the user to add the scheduler to a project.
#[test]
fn the_crate_does_not_depend_on_the_scheduler() {
    let output = Command::new(env!("CARGO"))
        .args([
            "metadata",
            "--offline",
            "--locked",
            "--no-deps",
            "--format-version",
            "1",
        ])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    let metadata: Value = serde_json::from_slice(&output.stdout).unwrap();
    let dependencies = metadata["packages"][0]["dependencies"].to_string();
    assert!(!dependencies.contains("shuttle"), "{dependencies}");
}
