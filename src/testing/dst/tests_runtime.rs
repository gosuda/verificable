use super::*;
use crate::testing::cases::Config;
use std::{cell::Cell, time::Duration};

fn context() -> Context<'static> {
    Context {
        package: "async-sample",
        root: Path::new("."),
        name: "joined",
        engine: "tokio",
        seed: None,
        count: None,
        replay: None,
        edition: None,
    }
}

#[test]
fn real_tokio_starts_fresh_and_executes_the_property_once_per_input() {
    let calls = Cell::new(0);
    let event = tokio(&context(), Cases::fixed([1, 2, 3]), |n| {
        // Timer creation needs an active runtime even before the first poll.
        let timer = tokio::time::sleep(Duration::from_secs(60));
        let calls = &calls;
        async move {
            assert_eq!(n, calls.get() + 1);
            calls.set(n);
            let start = tokio::time::Instant::now();
            timer.await;
            assert!(start.elapsed() >= Duration::from_secs(60));
            // If two cases share a runtime, the next timer will use wall
            // time and a second resume() will panic.
            tokio::time::resume();
        }
    })
    .unwrap();
    assert_eq!(event["status"], "sampled");
    assert_eq!(event["inputs"], 3);
    assert_eq!(calls.get(), 3);
    assert_eq!(event["replay_mode"], "input_only");
    assert_eq!(event["schedule_controlled"], false);
    assert!(event["replay_outcome"].is_null());
    for key in ["paths", "samples", "steps"] {
        assert_eq!(event[key], 0);
    }
}

#[test]
fn tokio_retries_only_the_admitted_failing_input_and_reports_the_outcome() {
    let mut ctx = context();
    let cases = Cases::fixed([0u8, 9, 22]).seed(u64::MAX);
    let check = |n| async move {
        assert_ne!(n, 9, "failure on {n}");
        assert_ne!(n, 22, "should have stopped");
    };
    let event = tokio(&ctx, cases, check).unwrap();
    assert_eq!(event["status"], "failed");
    assert_eq!(event["inputs"], 2);
    assert_eq!(event["failure"]["input"], 9);
    assert_eq!(event["failure"]["reproduced"], false);
    for key in ["schedule_seed", "path_seed", "trace", "states"] {
        assert_eq!(event["failure"].get(key), Some(&Value::Null));
    }
    let token = event["failure"]["replay"].as_str().unwrap();
    ctx.replay = Some(Replay::decode(token).unwrap());
    assert!(ctx.replay.as_ref().unwrap().matches(&event["failure"]));
    let cases = || Cases::generate(|_| -> u8 { panic!("must not draw") });
    let retry = tokio(&ctx, cases(), check).unwrap();
    assert_eq!(retry["status"], "failed");
    assert_eq!(retry["replay_outcome"], "same_failure");
    assert_eq!(retry["seed"], u64::MAX);
    assert_eq!(retry["inputs"], 1);
    assert_eq!(retry["failure"]["replay"], token);
    assert_eq!(retry["failure"]["reproduced"], true);
    let another = tokio(&ctx, cases(), |_| async { Err("other failure".into()) }).unwrap();
    assert_eq!(another["status"], "failed");
    assert_eq!(another["replay_outcome"], "different_failure");
    assert_ne!(another["failure"]["replay"], token);
    assert_eq!(another["failure"]["reproduced"], false);
    let now_ok = tokio(&ctx, cases(), |n| async move { assert_eq!(n, 9) }).unwrap();
    assert_eq!(now_ok["status"], "not_reproduced");
    assert_eq!(now_ok["replay_outcome"], "passed");
    assert!(now_ok["failure"].is_null());
    for changed in [Cases::fixed([1]), cases().requires(|&n| n < 9)] {
        assert!(matches!(tokio(&ctx, changed, check), Err(Error::Input(_))));
    }
}

#[test]
fn empty_exhausted_and_interrupted_batches_never_pass_on_real_tokio() {
    let budget = Config {
        max_paths: 0,
        ..Config::default()
    };
    for (cases, expected) in [
        (Cases::fixed([]), "empty"),
        (Cases::fixed([1u8]).requires(|_| false), "exhausted"),
        (Cases::fixed([1]).with(budget), "interrupted"),
        (
            Cases::fixed([1]).requires(|_| panic!("bad predicate")),
            "error",
        ),
    ] {
        let result = tokio(&context(), cases, |_| async { Ok(()) }).unwrap();
        assert_eq!(result["status"], expected);
        assert_eq!(result["inputs"], 0);
    }
}
