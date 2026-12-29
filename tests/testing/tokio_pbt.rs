//! The real Tokio checker executes the function as written. Only the input
//! can be replayed. A controlled schedule must never appear in these results.
use super::{Tester, cargo_home, command, json, target, unsafe_code::method};
use serde_json::{Value, json as object};

fn input_only(target: &Value) {
    for name in ["schedules", "cancellation"] {
        let run = method(target, name);
        assert_eq!(run["status"], "not_applicable", "{target}");
        assert_eq!(run["inputs"], 0, "{target}");
        assert!(run["orders"].is_null() && run["dropped_waits"].is_null());
        assert!(
            run["reason"]
                .as_str()
                .unwrap()
                .contains("outside the controlled model")
        );
    }
    let notes = target["notes"].to_string();
    assert!(
        notes.contains("Tokio 1.55.1") && notes.contains("only the input"),
        "{target}"
    );
}

const ECHO: &str = r"
#[hax_lib::ensures(|r| r == x)]
pub async fn echo(x: bool) -> bool {
    tokio::spawn(async move { x }).await.unwrap()
}
";

#[test]
fn a_tokio_call_leaves_other_functions_on_their_own_checkers() {
    let source = r"
use tokio::sync::Mutex;

#[cfg_attr(any(), verificable::cancel_invariant(*x.try_lock().unwrap() == old(*x.try_lock().unwrap())))]
pub async fn modeled(x: &Mutex<bool>) {
    let _: Mutex<bool> = Mutex::default();
    let _: Mutex<bool> = Mutex::from(false);
    let mut held = x.lock().await;
    *held = !*held;
    tokio::task::yield_now().await;
    *held = !*held;
}

pub fn direct(x: bool) { for _ in 0..1 { assert!(x || !x); } }
";
    let dir = verificable::Workspace::create(None).unwrap();
    let keep = dir.dir().join("kept");
    let value = json(
        &mut command(&["--cases", "16", "--keep", keep.to_str().unwrap()]),
        &format!("{source}{ECHO}"),
    );
    assert_eq!(value["exit_code"], 7, "{value}");
    assert_eq!(target(&value, "direct")["status"], "tested");
    let real = target(&value, "echo");
    assert_eq!(real["status"], "tested");
    input_only(real);
    let modeled = target(&value, "modeled");
    assert_eq!(method(modeled, "pbt")["status"], "passed", "{modeled}");
    assert_eq!(
        method(modeled, "schedules")["status"],
        "passed",
        "{modeled}"
    );
    let failure = &modeled["failure"];
    assert_eq!(failure["method"], "cancellation", "{modeled}");
    assert_eq!(failure["kind"], "invariant_violated");
    assert_eq!(failure["input"]["dropped"], "at wait 2");
    assert_eq!(failure["reproduced"], true);
    for (flavor, lock) in [
        (
            "shuttle",
            include_str!("../../src/testing/harness/shuttle.lock"),
        ),
        (
            "tokio",
            include_str!("../../src/testing/harness/tokio.lock"),
        ),
    ] {
        assert_eq!(
            std::fs::read_to_string(keep.join(flavor).join("Cargo.lock")).unwrap(),
            lock
        );
    }
}

#[test]
fn real_tokio_executes_timers_tasks_channels_and_macros() {
    let source = r"
use tokio as t;
use t::{select, task::JoinHandle, sync::{mpsc, oneshot, Notify}, time::{sleep, timeout, Duration}};

#[hax_lib::ensures(|r| r == x)]
pub async fn channel(x: bool) -> bool {
    let (tx, mut rx) = mpsc::channel(1);
    let (done, ready) = oneshot::channel();
    let task: JoinHandle<()> = t::spawn(async move {
        tx.send(x).await.unwrap();
        done.send(()).unwrap();
    });
    let (_, result) = t::join!(task, ready);
    result.unwrap();
    select! {
        biased;
        item = rx.recv() => item.unwrap(),
        _ = sleep(Duration::from_secs(1)) => panic!(),
    }
}

#[hax_lib::ensures(|r| r == x)]
pub async fn timer(x: bool) -> bool {
    let n = Notify::new();
    n.notify_one();
    timeout(Duration::from_secs(1), n.notified()).await.unwrap();
    sleep(Duration::ZERO).await;
    assert!(timeout(Duration::ZERO, std::future::pending::<()>()).await.is_err());
    *t::sync::RwLock::new(x).read().await
}

// pause panics if the harness or the previous input already paused time.
#[hax_lib::ensures(|r| r == x)]
pub async fn clock(x: bool) -> bool {
    t::time::pause();
    let before = t::time::Instant::now();
    let span = Duration::from_secs(3600);
    t::time::advance(span).await;
    assert_eq!(before.elapsed(), span);
    if x { t::time::resume(); }
    x
}

#[hax_lib::ensures(|r| r == x)]
pub async fn cancelled_child(x: bool) -> bool {
    let (started, ready) = oneshot::channel();
    let (held, released) = oneshot::channel::<()>();
    let task = t::task::spawn(async move {
        let _held = held;
        started.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    ready.await.unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(released.await.is_err());
    x
}

#[hax_lib::ensures(|r| r == *x.try_lock().unwrap())]
pub async fn owned(x: std::sync::Arc<tokio::sync::Mutex<bool>>) -> bool {
    *x.lock_owned().await
}
";
    let value = json(&mut command(&["--prove"]), &format!("{source}{ECHO}"));
    assert_eq!(value["exit_code"], 6, "{value}");
    assert_eq!(value["file_verified"], false);
    for name in [
        "echo",
        "channel",
        "timer",
        "clock",
        "cancelled_child",
        "owned",
    ] {
        let t = target(&value, name);
        input_only(t);
        assert_eq!(t["status"], "tested", "{t}");
        assert_eq!(t["property"], "contracts");
        let pbt = method(t, "pbt");
        assert_eq!(pbt["inputs"], 2);
        assert_eq!(pbt["exhaustive"], true);
    }
}

#[test]
fn a_contract_failure_replays_just_the_input() {
    let bad = ECHO.replace("{ x }", "{ !x }");
    let first = json(&mut command(&["--prove"]), &bad);
    assert_eq!(first["exit_code"], 7, "{first}");
    let t = target(&first, "echo");
    input_only(t);
    let failure = &t["failure"];
    assert_eq!(failure["kind"], "ensures_violated");
    assert_eq!(failure["method"], "pbt");
    assert_eq!(failure["order"], object!([]));
    assert_eq!(failure["input"], object!({"x": "false"}));
    assert_eq!(failure["result"], "true");
    assert_eq!(failure["reproduced"], true);
    let token = failure["replay"].as_str().unwrap();
    let replay = |source| {
        json(
            &mut command(&["--function", "echo", "--replay", token]),
            source,
        )
    };
    let again = replay(&bad);
    assert_eq!(again["exit_code"], 7, "{again}");
    let repeated = &target(&again, "echo")["failure"];
    for field in ["method", "kind", "input", "order", "result", "replay"] {
        assert_eq!(repeated[field], failure[field]);
    }
    let fixed = replay(ECHO);
    assert_eq!(fixed["exit_code"], 8, "{fixed}");
    let t = target(&fixed, "echo");
    assert_eq!(t["missing"], object!(["pbt"]));
    assert!(
        method(t, "pbt")["reason"]
            .as_str()
            .unwrap()
            .contains("input passes")
    );
    let rejected = replay(&format!("#[hax_lib::requires(x)]{bad}"));
    assert_eq!(rejected["exit_code"], 8, "{rejected}");
    let pbt = method(target(&rejected, "echo"), "pbt");
    assert_eq!(pbt["inputs"], 0);
    assert_eq!(pbt["filtered"], 1);
    assert!(
        pbt["reason"]
            .as_str()
            .unwrap()
            .contains("rejects the replayed input")
    );
}

#[test]
fn panic_contract_and_drop_failures_keep_their_kind() {
    let source = r#"
use tokio::time::{sleep, Duration};

#[hax_lib::requires(if x { panic!("before") } else { true })]
pub async fn before(x: bool) { sleep(Duration::ZERO).await; }

#[hax_lib::ensures(|r| if r { panic!("after") } else { true })]
pub async fn after(x: bool) -> bool { tokio::spawn(async move { x }).await.unwrap() }

pub async fn worker(x: bool) {
    tokio::spawn(async move { if x { panic!("child") } }).await.unwrap();
}

pub async fn overflow(x: u8) -> u8 {
    tokio::spawn(async move { x }).await.unwrap() + 1
}

pub struct ResultWithDrop(bool);
impl Drop for ResultWithDrop {
    fn drop(&mut self) { if self.0 { panic!("dropped result") } }
}
pub async fn result(x: bool) -> ResultWithDrop {
    sleep(Duration::ZERO).await;
    ResultWithDrop(x)
}

#[cfg_attr(any(), verificable::cancel_invariant(*x == old(*x)))]
pub async fn changed(x: &mut bool) {
    sleep(Duration::ZERO).await;
    *x = true;
}

#[hax_lib::ensures(|r| r != *x && r == *future(x))]
#[cfg_attr(any(), verificable::cancel_invariant(*x != old(*x)))]
pub async fn toggle(x: &mut bool) -> bool {
    sleep(Duration::ZERO).await;
    *x = !*x;
    *x
}

// A wildcard does not move the result. Its guard still has to be gone by
// the time the checker reads the completed state.
#[hax_lib::ensures(|_| x.try_lock().is_ok())]
#[cfg_attr(any(), verificable::cancel_invariant(x.try_lock().is_ok()))]
pub async fn returning(x: &tokio::sync::Mutex<bool>) -> tokio::sync::MutexGuard<'_, bool> {
    sleep(Duration::ZERO).await;
    x.lock().await
}
"#;
    let value = json(&mut command(&["--prove"]), source);
    assert_eq!(value["exit_code"], 7, "{value}");
    for (name, input, kind, message) in [
        ("before", "true", "requires_panicked", "before"),
        ("after", "true", "ensures_panicked", "after"),
        ("worker", "true", "function_panicked", "child"),
        ("overflow", "255", "function_panicked", "overflow"),
        ("result", "true", "function_panicked", "dropped result"),
        ("changed", "false", "invariant_violated", ""),
    ] {
        let t = target(&value, name);
        input_only(t);
        let f = &t["failure"];
        assert_eq!(f["kind"], kind, "{t}");
        assert_eq!(f["method"], "pbt");
        assert_eq!(f["input"]["x"], input);
        assert!(f["message"].as_str().unwrap().contains(message), "{t}");
        assert_eq!(f["reproduced"], true, "{t}");
    }
    for name in ["toggle", "returning"] {
        let completed = target(&value, name);
        assert_eq!(completed["status"], "tested", "{completed}");
        assert!(
            completed["notes"]
                .to_string()
                .contains("only after a completed call")
        );
    }
}

#[test]
fn filters_and_an_unavailable_required_method_remain_incomplete() {
    let source = r"
#[hax_lib::requires(x && !x)]
pub async fn none(x: bool) { tokio::spawn(async { panic!() }).await.unwrap(); }

#[hax_lib::requires(x == 20)]
pub async fn one(x: u64) { tokio::spawn(async move { assert_eq!(x, 20) }).await.unwrap(); }

pub async fn miri(x: bool) -> bool {
    let value = tokio::spawn(async move { x }).await.unwrap();
    unsafe { *std::ptr::from_ref(&value) }
}
";
    let result = json(&mut command(&["--prove", "--cases", "16"]), source);
    assert_eq!(result["exit_code"], 8, "{result}");
    let none = method(target(&result, "none"), "pbt");
    assert_eq!(none["inputs"], 0);
    assert_eq!(none["filtered"], 2);
    assert_eq!(none["status"], "missing");
    let one = method(target(&result, "one"), "pbt");
    assert_eq!(one["inputs"], 1, "{one}");
    assert_eq!(one["exhaustive"], false);
    assert_eq!(one["status"], "missing");
    let miri = target(&result, "miri");
    assert_eq!(method(miri, "pbt")["status"], "passed");
    assert_eq!(miri["status"], "incomplete");
    assert_eq!(miri["missing"], object!(["miri"]));
    assert!(
        method(miri, "miri")["reason"]
            .as_str()
            .unwrap()
            .contains("Tokio")
    );
}

#[test]
fn paused_tokio_time_cannot_stop_the_input_watchdog() {
    let source = r"
pub async fn stuck(x: bool) {
    tokio::time::pause();
    if x { std::future::pending::<()>().await; }
}
";
    let value = json(&mut command(&[]), source);
    assert_eq!(value["exit_code"], 7, "{value}");
    let t = target(&value, "stuck");
    input_only(t);
    let f = &t["failure"];
    assert_eq!(f["kind"], "timed_out");
    assert_eq!(f["input"]["x"], "true");
    assert_eq!(f["reproduced"], true);
    assert_eq!(method(t, "pbt")["inputs"], 1);
}

#[test]
fn real_tokio_is_no_escape_from_the_source_checks() {
    for (source, reason) in [
        (
            "mod tokio {} pub async fn f() { tokio::spawn(async {}); }",
            "shadows",
        ),
        (
            "pub async fn f() { mod tokio {} tokio::spawn(async {}); }",
            "shadows",
        ),
        (
            "use other as tokio; pub async fn f() { tokio::spawn(async {}); }",
            "shadows",
        ),
        (
            "pub async fn f() { tokio::spawn(async { missing::work(); }); }",
            "`missing`",
        ),
        (
            "pub async fn f() { tokio::select! { _ = tokio::fs::read(\"x\") => {} } }",
            "tokio::fs",
        ),
        (
            "pub async fn f() { tokio::spawn(async { std::thread::spawn(|| {}); }); }",
            "std::thread",
        ),
        (
            "pub async fn f(tx: tokio::sync::oneshot::Sender<bool>) {}",
            "no input generator",
        ),
        (
            "#[hax_lib::ensures(|r| future(x) == r)] pub async fn f(x: bool) -> bool { tokio::spawn(async move { x }).await.unwrap() }",
            "future(x)",
        ),
    ] {
        let plan = Tester::default().plan(source, Some("f")).unwrap().json();
        let t = target(&plan, "f");
        assert_eq!(t["status"], "unsupported", "{source}: {t}");
        let message = t["reason"].as_str().unwrap();
        assert!(
            message.contains(reason) && message.contains("dst_test!"),
            "{source}: {message}"
        );
    }
}

#[test]
fn an_ill_typed_contract_keeps_the_build_error_and_does_not_count_as_a_run() {
    let source = ECHO.replace("r == x", "r + x");
    let value = json(&mut command(&["--prove"]), &source);
    assert_eq!(value["exit_code"], 3, "{value}");
    assert_eq!(value["error"]["stage"], "test-build");
    let t = target(&value, "echo");
    assert_eq!(t["status"], "incomplete", "{t}");
    let pbt = method(t, "pbt");
    assert_eq!(pbt["inputs"], 0);
    let reason = pbt["reason"].as_str().unwrap();
    assert!(reason.contains("did not compile") && reason.contains("dst_test!"));
}

#[test]
fn unavailable_tokio_does_not_count_as_a_test() {
    let Some(home) = cargo_home("[net]\noffline = true") else {
        return;
    };
    let value = json(command(&[]).env("CARGO_HOME", home.path()), ECHO);
    assert_eq!(value["exit_code"], 8, "{value}");
    let t = target(&value, "echo");
    assert_eq!(t["missing"], object!(["pbt"]));
    let pbt = method(t, "pbt");
    assert_eq!(pbt["inputs"], 0);
    let reason = pbt["reason"].as_str().unwrap();
    assert!(reason.contains("pinned Tokio") && reason.contains("dst_test!"));
}
