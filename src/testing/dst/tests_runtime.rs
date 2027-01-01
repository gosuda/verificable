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
fn host_restart_rebuilds_the_server_and_each_input_has_its_own_clock() {
    let ctx = Context {
        engine: "turmoil",
        ..context()
    };
    let event = turmoil(&ctx, Cases::fixed([1u8, 2]), |world, delay| {
        let boots = std::rc::Rc::new(Cell::new(0));
        let starts = boots.clone();
        world.host("api", move || {
            let starts = starts.clone();
            async move {
                starts.set(starts.get() + 1);
                std::future::pending().await
            }
        });
        world.restart("api", 3, 4 + usize::from(delay));
        world.client("reader", async move {
            ::tokio::time::sleep(Duration::from_millis(12)).await;
            assert_eq!(boots.get(), 2);
            Ok(())
        });
    })
    .unwrap();
    assert_eq!(event["status"], "sampled", "{event}");
    assert_eq!(event["inputs"], 2);
    assert_eq!(event["steps"], 0);
}

#[test]
fn an_empty_early_or_unfinished_host_check_never_passes() {
    let ctx = Context {
        engine: "turmoil",
        ..context()
    };
    let cases = || Cases::fixed([()]);
    let empty = turmoil(&ctx, cases(), |_, _| {}).unwrap();
    let early = turmoil(&ctx, cases(), |world, _| {
        world.host("db", std::future::pending);
        world.restart("db", 5, 10);
        world.client("test", async { Ok(()) });
    })
    .unwrap();
    let stuck = turmoil(&ctx, cases(), |world, _| {
        world.client("test", std::future::pending());
    })
    .unwrap();
    for (event, why) in [
        (empty, "Blocked"),
        (early, "External"),
        (stuck, "StepLimit"),
    ] {
        assert_eq!(event["status"], "interrupted", "{event}");
        assert_eq!(event["interruption"], why);
        assert!(event["failure"].is_null());
    }
}

#[test]
fn failed_server_does_not_leak_into_a_second_run_or_another_engine() {
    let ctx = Context {
        engine: "turmoil",
        ..context()
    };
    let cases = || Cases::fixed([()]).seed(99);
    let event = turmoil(&ctx, cases(), |world, _| {
        world.host("db", || async { Err("rejected".into()) });
        world.client("test", std::future::pending());
    })
    .unwrap();
    assert_eq!(event["status"], "failed");
    assert!(
        event["failure"]["reason"]
            .as_str()
            .unwrap()
            .contains("rejected")
    );
    let record =
        |event: &Value| Replay::decode(event["failure"]["replay"].as_str().unwrap()).unwrap();
    let bad = record(&event);
    let real = tokio(&context(), cases(), |_| async { Err("other".to_string()) }).unwrap();
    assert!(!bad.different_failure(&record(&real)));
    let good = turmoil(&ctx, cases(), |world, _| {
        world.host("db", std::future::pending);
        world.client("test", async { Ok(()) });
    })
    .unwrap();
    assert_eq!(good["status"], "sampled");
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
            tokio::time::advance(Duration::from_secs(60)).await;
            timer.await;
            assert!(start.elapsed() >= Duration::from_secs(60));
            // If two cases share a runtime, the next advance() will panic.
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
    assert!(event.get("seeded_samples").is_none());
    assert!(event.get("seeded_starts").is_none());
}

#[test]
fn a_property_that_always_panics_records_and_retries_the_failure() {
    let run = |ctx: &Context<'_>| {
        let cases = Cases::fixed([5u8]);
        let check = |n: u8| async move { panic!("failure {n}") };
        if ctx.engine == "tokio" {
            tokio(ctx, cases, check)
        } else {
            sim(ctx, cases, check)
        }
        .unwrap()
    };
    for engine in ["tokio", "sim"] {
        let mut ctx = Context {
            engine,
            ..context()
        };
        let event = run(&ctx);
        assert_eq!(event["status"], "failed");
        let bad = &event["failure"];
        assert!(bad["reason"].as_str().unwrap().contains("failure 5"));
        ctx.replay = Some(Replay::decode(bad["replay"].as_str().unwrap()).unwrap());
        let retry = run(&ctx);
        assert_eq!(retry["replay_outcome"], "same_failure");
        assert_eq!(retry["failure"]["reproduced"], true);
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

#[test]
fn simulation_replays_only_the_recorded_branch_timer_and_observation() {
    use crate::testing::sim as controlled;
    let mut ctx = Context {
        engine: "sim",
        seed: Some(u64::MAX),
        ..context()
    };
    let run = |ctx: &Context<'_>,
               values: Vec<u8>,
               seed,
               delay,
               observed,
               extra_yield,
               reason: &'static str| {
        sim(ctx, Cases::fixed(values).seed(seed), move |n| async move {
            let branch = controlled::select! {
                _ = std::future::ready(()) => 0,
                _ = std::future::ready(()) => 1,
            };
            if extra_yield {
                controlled::task::yield_now().await;
            }
            controlled::time::sleep(Duration::from_millis(delay)).await;
            controlled::observe(format!("{observed}:{n}"));
            if branch == 1 && n == 9 {
                return Err(reason.into());
            }
            Ok(())
        })
    };
    let original = |ctx: &Context<'_>| run(ctx, vec![0, 9], 42, 10, "ready", false, "late");
    let first = original(&ctx).unwrap();
    assert_eq!(first["status"], "failed");
    assert_eq!(first["paths"], 4);
    assert_eq!(first["failures"], 1);
    assert_eq!(first["schedule_controlled"], true);
    assert_eq!(first["replay_mode"], "controlled_path");
    assert!(first["replay_outcome"].is_null());
    let failure = &first["failure"];
    assert_eq!(failure["input"], 9);
    assert_eq!(failure["schedule_seed"], 0);
    let token = failure["replay"].as_str().unwrap();
    ctx.seed = None;
    ctx.replay = Some(Replay::decode(token).unwrap());
    let again = original(&ctx).unwrap();
    assert_eq!(again["inputs"], 1);
    assert_eq!(again["paths"], 1);
    assert_eq!(again["seed"], u64::MAX);
    assert_eq!(again["replay_outcome"], "same_failure");
    assert_eq!(again["failure"]["reproduced"], true);
    for field in [
        "input",
        "replay",
        "trace",
        "states",
        "reason",
        "schedule_seed",
    ] {
        assert_eq!(again["failure"][field], failure[field]);
    }
    for changed in [
        run(&ctx, vec![0, 8], 42, 10, "ready", false, "late"),
        run(&ctx, vec![0, 9], 43, 10, "ready", false, "late"),
        run(&ctx, vec![0, 9], 42, 11, "ready", false, "late"),
        run(&ctx, vec![0, 9], 42, 10, "other", false, "late"),
        run(&ctx, vec![0, 9], 42, 10, "ready", true, "late"),
        run(&ctx, vec![0, 9], 42, 10, "ready", false, "early"),
        sim(&ctx, Cases::fixed([9u8]).seed(42), |_| async {}),
    ] {
        assert!(matches!(changed, Err(Error::Input(_))));
    }
}
