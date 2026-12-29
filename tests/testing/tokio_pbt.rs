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
    assert!(pbt["reason"].as_str().unwrap().contains("pinned Tokio"));
}
