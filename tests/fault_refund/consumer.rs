//! Exercise the packaged example as a downstream test with no direct Tokio dependency.
use super::{Action, Input, Plan};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

const REGISTRATION: &str = "tests/verificable_dst.rs";
const EXAMPLE: &str = include_str!("../../examples/fault_refund.rs");
const SUITE: &str = r#"
include!("fixtures/fault_refund.rs");
verificable::dst_test!(live, tokio, requests(), |r| refund(r, Engine::Tokio, Policy::OncePerId));
verificable::dst_test!(controlled, sim, requests(), |r| refund(r, Engine::Sim, Policy::OncePerId));
verificable::dst_test!(live_bug, tokio, requests(), |r| refund(r, Engine::Tokio, Policy::EveryAttempt));
verificable::dst_test!(controlled_bug, sim, requests(), |r| refund(r, Engine::Sim, Policy::EveryAttempt));
"#;

fn setup(root: &Path) {
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    let manifest = format!(
        r#"[package]
name = "refund-consumer"
version = "0.1.0"
edition = "2024"

[workspace]
[dev-dependencies]
verificable = {{ path = {:?}, features = ["tokio"] }}
"#,
        env!("CARGO_MANIFEST_DIR")
    );
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::create_dir_all(root.join("tests/fixtures")).unwrap();
    fs::write(root.join(REGISTRATION), SUITE).unwrap();
    cargo(root, &["generate-lockfile", "--offline"], 0);
}

fn cargo(root: &Path, args: &[&str], code: i32) -> String {
    let target = root.join("target");
    let out = Command::new(env!("CARGO"))
        .current_dir(root)
        .env("CARGO_TARGET_DIR", &target)
        .env("CARGO_BUILD_BUILD_DIR", &target)
        .env("CARGO_PROFILE_TEST_DEBUG", "0")
        .env("CARGO_INCREMENTAL", "0")
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap()
}

fn project(root: &Path, token: Option<&str>, code: i32) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(root)
        .args(["verificable", "test", "--json"]);
    if let Some(token) = token {
        cmd.args(["--dst-replay", token]);
    }
    let output = cmd.output().unwrap();
    assert_eq!(output.status.code(), Some(code));
    let mut report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["exit_code"], code);
    assert_eq!(report["verified"], false);
    report["files"]
        .as_array_mut()
        .unwrap()
        .iter_mut()
        .find(|file| file["path"] == REGISTRATION)
        .unwrap()
        .take()
}

fn cargo_test(root: &Path) -> String {
    cargo(
        root,
        &[
            "test",
            "--locked",
            "--offline",
            "--",
            "--show-output",
            "--test-threads=1",
        ],
        101,
    )
}

fn records(log: &str) -> Vec<Value> {
    log.lines()
        .filter_map(|line| {
            let (_, json) = line.split_once("verificable dst ")?;
            Some(serde_json::from_str(json).unwrap())
        })
        .collect()
}

fn replay(root: &Path, dst: &Value, controlled: bool) {
    let failure = &dst["failure"];
    let input: Input = serde_json::from_value(failure["input"].clone()).unwrap();
    let plan = Plan::new().on("refund.save", 1, Action::LoseResponse);
    assert_eq!(input, ((7, 100), plan));
    assert!(
        failure["reason"]
            .as_str()
            .unwrap()
            .contains("id=7 expected=100 paid=200")
    );
    if controlled {
        let states = failure["states"].as_str().unwrap();
        assert!(states.contains("refund.save") && states.contains("ResponseLost"));
        assert!(states.contains("receipt=(7, 100) paid=200"));
        assert!(dst["steps"].as_u64().unwrap() > 1);
    } else {
        assert_eq!(dst["steps"], 0);
        assert!(failure["trace"].is_null() && failure["states"].is_null());
    }
    let token = failure["replay"].as_str().unwrap();
    let retried = project(root, Some(token), 7);
    assert_eq!(retried["targets"].as_array().unwrap().len(), 1);
    let actual = &retried["targets"][0]["dst"];
    assert_eq!(actual["name"], dst["name"]);
    assert_eq!(actual["inputs"], 1);
    assert_eq!(actual["paths"], u64::from(controlled));
    assert_eq!(actual["replay_outcome"], "same_failure");
    assert_eq!(actual["failure"]["reproduced"], true);
    for key in ["input", "trace", "states", "reason", "replay"] {
        assert!(
            actual["failure"][key] == failure[key],
            "replay changed {key}"
        );
    }
}

#[test]
fn cargo_and_the_cli_agree_on_both_engines_and_their_replay_limits() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    setup(root);
    let fixture = root.join("tests/fixtures/fault_refund.rs");
    fs::write(&fixture, EXAMPLE).unwrap();
    let bare = cargo_test(root);
    let events = records(&bare);
    assert_eq!(events.len(), 4);
    let suite = project(root, None, 7);
    let targets = suite["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 4);
    for target in targets {
        let dst = &target["dst"];
        let name = target["name"].as_str().unwrap();
        let controlled = dst["engine"] == "sim";
        assert!(events.contains(dst), "Cargo and CLI disagree on {name}");
        assert_eq!(
            target["methods"][0]["name"],
            if controlled { "dst" } else { "pbt" }
        );
        assert_eq!(dst["inputs"], 1);
        assert_eq!(dst["schedule_controlled"], controlled);
        assert_eq!(dst["paths"], u64::from(controlled));
        assert_eq!(
            dst["replay_mode"],
            if controlled {
                "controlled_path"
            } else {
                "input_only"
            }
        );
        if !name.ends_with("_bug") {
            assert_eq!(target["status"], "tested");
            assert!(dst["failure"].is_null());
            continue;
        }

        assert_eq!(target["status"], "failed");
        let token = dst["failure"]["replay"].as_str().unwrap();
        assert!(bare.contains(&format!("cargo verificable test --dst-replay {token}")));
        replay(root, dst, controlled);
    }

    // The same refund still fails. Removing the injected call observations
    // alone must invalidate the controlled replay.
    let broken = targets
        .iter()
        .find(|t| t["name"] == "controlled_bug")
        .unwrap();
    let token = broken["dst"]["failure"]["replay"].as_str().unwrap();
    fs::write(
        fixture,
        EXAMPLE.replace("plan.sim_injector()", "plan.injector()"),
    )
    .unwrap();
    let rerun = records(&cargo_test(root));
    let other = rerun
        .iter()
        .find(|event| event["name"] == "controlled_bug")
        .unwrap();
    for key in ["input", "trace", "reason"] {
        assert_eq!(other["failure"][key], broken["dst"]["failure"][key]);
    }
    assert_ne!(
        other["failure"]["states"],
        broken["dst"]["failure"]["states"]
    );
    let changed = project(root, Some(token), 2);
    assert_eq!(changed["status"], "input_error");
}
