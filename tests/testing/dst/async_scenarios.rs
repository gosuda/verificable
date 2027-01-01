//! Check a downstream dev-dependency, Cargo's generated tests and the
//! project's frozen build. No Tokio dependency on the CLI is required.
use super::*;

const GOOD: &str = r#"
use std::{rc::Rc, time::Duration};
use verificable::testing::{cases::{Cases, Config}, dst::tokio, sim};

async fn relay<T: Send + 'static>(input: T) -> T {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let sent: tokio::task::JoinHandle<()> = tokio::spawn(async move {
        tokio::task::yield_now().await;
        tx.send(input).await.unwrap();
    });
    let output = tokio::select! {
        Some(value) = rx.recv() => value,
        _ = tokio::time::sleep(Duration::from_secs(5)) => panic!("no reply"),
    };
    sent.await.unwrap();
    output
}

verificable::dst_test!(real, tokio, Cases::any::<u8>().with(Config {
    cases: 4, ..Config::default()
}).seed(23), |n| async move {
    let local = Rc::new(n);
    let timer = tokio::time::timeout(Duration::from_secs(30), std::future::pending::<()>());
    assert!(timer.await.is_err());
    assert_eq!(relay::<u8>(n).await, *local);
    let (updates, mut watch) = tokio::sync::watch::channel(n);
    updates.send(n.wrapping_add(1)).unwrap();
    watch.changed().await.unwrap();
    assert_eq!(*watch.borrow_and_update(), n.wrapping_add(1));
    let text = tokio::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")).await.unwrap();
    let loaded = tokio::task::spawn_blocking(move || text.contains("[package]")).await.unwrap();
    assert!(loaded);
    Ok(())
});

verificable::dst_test!(controlled, sim, Cases::fixed([1u8, 2]).seed(23), |n| async move {
    let (tx, rx) = sim::sync::oneshot::channel();
    let child = sim::spawn(async move {
        sim::time::sleep(Duration::from_millis(1)).await;
        tx.send(n).unwrap();
    });
    let value = sim::time::timeout(Duration::from_secs(1), rx).await.unwrap().unwrap();
    sim::observe(value.to_string());
    assert_eq!(n, value);
    child.await.unwrap();
});
"#;

fn consumer(source: &str) -> Consumer {
    let app = Consumer::with_features(&["tokio"]);
    fs::write(app.root.join("src/lib.rs"), "").unwrap();
    app.write(source);
    app
}

#[test]
fn simulated_host_refunds_retry_the_input_without_claiming_a_schedule() {
    let fixed = include_str!("../../../examples/turmoil/refund.rs");
    let broken = fixed.replace("DEDUPLICATE: bool = true", "DEDUPLICATE: bool = false");
    let app = consumer(&broken);
    let cargo = app.cargo(&["test", "--", "--test-threads=1"], false);
    let failed = app.project(&[], 7);
    agree(&cargo, &failed, 1);
    let check = target(dst(&failed), "refund");
    assert_eq!(check["property"], "turmoil");
    assert_eq!(check["failure"]["method"], "dst");
    let receipt = &check["dst"];
    assert_eq!(receipt["inputs"], 2);
    assert_eq!(receipt["failure"]["input"], true);
    assert!(
        receipt["failure"]["reason"]
            .as_str()
            .unwrap()
            .contains("paid 200 cents")
    );
    let token = receipt["failure"]["replay"].as_str().unwrap();
    let again = app.project(&["--dst-replay", token], 7);
    let retried = &target(dst(&again), "refund")["dst"];
    assert_eq!(retried["inputs"], 1);
    assert_eq!(retried["replay_outcome"], "same_failure");

    app.write(fixed);
    let changed = app.project(&["--dst-replay", token], 8);
    assert_eq!(
        target(dst(&changed), "refund")["dst"]["replay_outcome"],
        "passed"
    );
    let good = app.project(&[], 6);
    let cargo = app.cargo(&["test", "--", "--show-output"], true);
    agree(&cargo, &good, 1);
    let success = target(dst(&good), "refund");
    assert_eq!(success["methods"][0]["exhaustive"], false);
    assert_eq!(success["dst"]["status"], "sampled");
    for event in [receipt, retried, &success["dst"]] {
        assert_eq!(event["schedule_controlled"], false);
        assert_eq!(event["replay_mode"], "input_only");
        for key in ["paths", "steps", "samples"] {
            assert_eq!(event[key], 0);
        }
    }

    for (report, outcome) in [
        (&failed, None),
        (&again, Some("same_failure")),
        (&changed, Some("passed")),
        (&good, None),
    ] {
        let path = app.dir.path().join("report.json");
        fs::write(&path, report.to_string()).unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["verificable", "evidence", "--json"])
            .arg(&path)
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "evidence for {outcome:?}, exit {}: {}",
            report["exit_code"],
            String::from_utf8_lossy(&output.stderr)
        );
        let doc: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(doc["report"]["exit_code"], report["exit_code"]);
        let row = doc["records"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["subject"]["mode"] == "turmoil")
            .unwrap();
        assert_eq!(row["method"], "dst");
        assert_eq!(row["replay"]["mode"], "input_only");
        assert_eq!(row["replay"]["schedule_controlled"], false);
        assert_eq!(row["replay"]["outcome"].as_str(), outcome);
        assert!(
            !output
                .stdout
                .windows(token.len())
                .any(|s| s == token.as_bytes())
        );
    }
}

#[test]
fn runs_tokio_and_sim_properties_in_both_commands() {
    let app = consumer(GOOD);
    let bare = app.cargo(&["test", "--", "--show-output", "--test-threads=1"], true);
    let project = app.project(&["--prove"], 6);
    agree(&bare, &project, 2);
    let suite = dst(&project);
    let real = target(suite, "real");
    assert_eq!(real["status"], "tested");
    assert_eq!(real["methods"].as_array().unwrap().len(), 1);
    assert_eq!(real["methods"][0]["exhaustive"], false);
    assert_eq!(real["methods"][0]["inputs"], 4);
    assert_eq!(real["dst"]["schedule_controlled"], false);
    assert_eq!(real["dst"]["replay_mode"], "input_only");
    for key in ["paths", "steps", "samples"] {
        assert_eq!(real["dst"][key], 0);
    }
    let sim = target(suite, "controlled");
    assert_eq!(sim["status"], "tested");
    assert_eq!(sim["dst"]["schedule_controlled"], true);
    assert_eq!(sim["dst"]["replay_mode"], "controlled_path");
    assert_eq!(sim["dst"]["inputs"], 2);
    assert!(sim["dst"]["steps"].as_u64().unwrap() > 0);
}

const FAILURES: &str = r#"
use std::time::Duration;
use verificable::testing::{cases::Cases, dst::tokio, sim};

verificable::dst_test!(real, tokio, Cases::fixed([0u8, 9]).seed(42), |n| async move {
    let value = tokio::spawn(async move { n }).await.unwrap();
    assert_ne!(value, 9, "incorrect balance");
});

verificable::dst_test!(controlled, sim, Cases::fixed([9u8]).seed(42), |n| async move {
    let branch = sim::select! {
        _ = std::future::ready(n) => 1,
        _ = std::future::ready(n) => 2,
    };
    sim::time::sleep(Duration::from_millis(10)).await;
    sim::observe(format!("branch {branch}"));
    if branch == 2 {
        return Err("late".into());
    }
    Ok(())
});
"#;

#[test]
fn retries_tokio_inputs_and_replays_only_the_controlled_path() {
    let app = consumer(FAILURES);
    let cargo = app.cargo(&["test", "--", "--test-threads=1"], false);
    let failed = app.project(&["--prove"], 7);
    agree(&cargo, &failed, 2);
    let real = target(dst(&failed), "real");
    let controlled = target(dst(&failed), "controlled");
    assert_eq!(real["failure"]["kind"], "function_panicked");
    assert_eq!(real["failure"]["method"], "pbt");
    assert_eq!(real["dst"]["failure"]["input"], 9);
    assert_eq!(controlled["failure"]["method"], "dst");
    assert_eq!(controlled["dst"]["paths"], 2);
    assert_eq!(controlled["dst"]["failures"], 1);
    for item in [real, controlled] {
        let token = item["failure"]["replay"].as_str().unwrap();
        assert!(cargo.contains(&format!("cargo verificable test --dst-replay {token}")));
        let retried = app.project(&["--dst-replay", token], 7);
        assert_eq!(retried["seed"], 42);
        let suite = dst(&retried);
        assert_eq!(suite["targets"].as_array().unwrap().len(), 1);
        let run = target(suite, item["name"].as_str().unwrap());
        assert_eq!(run["failure"]["reproduced"], true);
        assert_eq!(run["failure"]["replay"], token);
        assert_eq!(run["dst"]["inputs"], 1);
        assert_eq!(run["dst"]["replay_outcome"], "same_failure");
        assert_eq!(run["dst"]["paths"], u64::from(item == controlled));
    }
    let real_token = real["failure"]["replay"].as_str().unwrap();
    let controlled_token = controlled["failure"]["replay"].as_str().unwrap();
    app.write(&FAILURES.replace("incorrect balance", "different failure"));
    let different = app.project(&["--dst-replay", real_token], 7);
    let actual = target(dst(&different), "real");
    assert_eq!(actual["dst"]["replay_outcome"], "different_failure");
    assert_eq!(actual["failure"]["reproduced"], false);
    assert_ne!(actual["failure"]["replay"], real_token);

    app.write(
        &FAILURES
            .replace("value, 9", "value, 8")
            .replace("millis(10)", "millis(11)"),
    );
    let passed = app.project(&["--dst-replay", real_token], 8);
    let actual = target(dst(&passed), "real");
    assert_eq!(actual["status"], "incomplete");
    assert_eq!(actual["dst"]["replay_outcome"], "passed");
    assert_eq!(actual["dst"]["status"], "not_reproduced");
    assert!(actual["failure"].is_null());
    let changed = app.project(&["--dst-replay", controlled_token], 2);
    assert_eq!(dst(&changed)["status"], "input_error");
}
