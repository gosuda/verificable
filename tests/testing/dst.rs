//! Real consumers only. The CLI must never run this crate's whole test suite.
use super::*;
use std::path::PathBuf;

const SUITE: &str = "tests/verificable_dst.rs";
const SETUP: &str = include_str!("dst/scenarios.rs");
const LOCKED: &str = include_str!("../../examples/refund_schedule/mutex.rs");
const RACY: &str = include_str!("../../examples/refund_schedule/split.rs");
const LIB: &str = "pub fn count(xs: &[u8]) -> usize { xs.len() }";
const DEP: &str = env!("CARGO_MANIFEST_DIR");

struct Consumer {
    dir: tempfile::TempDir,
    root: PathBuf,
}

impl Consumer {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("user project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests/fixtures")).unwrap();
        let manifest = format!(
            "[package]\nname='consumer'\nversion='0.1.0'\nedition='2021'\n[dev-dependencies]\nverificable={{path={DEP:?}}}\n"
        );
        fs::write(root.join("Cargo.toml"), manifest).unwrap();
        fs::write(root.join("src/lib.rs"), LIB).unwrap();
        fs::write(root.join("tests/fixtures/withdraw.rs"), LOCKED).unwrap();
        let app = Self { dir, root };
        app.write(SETUP);
        app
    }

    fn write(&self, text: &str) {
        let logs = format!("{:?}", self.dir.path());
        fs::write(
            self.root.join(SUITE),
            text.replace("\"OBSERVATIONS\"", &logs),
        )
        .unwrap();
    }

    fn log(&self, name: &str) -> String {
        let path = self.dir.path().join(name);
        let data = fs::read_to_string(&path).unwrap();
        fs::remove_file(path).unwrap();
        data
    }

    fn cargo(&self, args: &[&str], success: bool) -> String {
        let target = self.dir.path().join("build");
        let output = Command::new(env!("CARGO"))
            .args(args)
            .env("CARGO_NET_OFFLINE", "true")
            .env("CARGO_TARGET_DIR", &target)
            .env("CARGO_BUILD_BUILD_DIR", &target)
            .env("CARGO_PROFILE_TEST_DEBUG", "0")
            .env("CARGO_INCREMENTAL", "0")
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert_eq!(output.status.success(), success, "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    }

    fn project(&self, args: &[&str], code: i32) -> Value {
        let output = command(args)
            .arg("--json")
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["exit_code"], code, "{value}");
        assert_eq!(value["verified"], false);
        value
    }
}

fn dst(project: &Value) -> &Value {
    project["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["path"] == SUITE)
        .unwrap()
}

fn agree(log: &str, project: &Value, count: usize) {
    let records: Vec<Value> = log
        .lines()
        .filter_map(|line| {
            let (_, json) = line.split_once("verificable dst ")?;
            Some(serde_json::from_str(json).unwrap())
        })
        .collect();
    assert_eq!(records.len(), count, "{log}");
    let file = dst(project);
    assert_eq!(file["targets"].as_array().unwrap().len(), count);
    for record in records {
        let item = target(file, record["name"].as_str().unwrap());
        assert_eq!(item["dst"], record);
        assert_eq!(item["methods"][0]["name"], "dst");
    }
}

#[test]
fn cargo_and_project_execute_the_same_batch_paths_and_independent_tests() {
    let app = Consumer::new();
    let root = &app.root;
    let original = fs::read(root.join(SUITE)).unwrap();
    let manifest = fs::read(root.join("Cargo.toml")).unwrap();
    for _ in 0..2 {
        let result = init(root, &[]);
        assert!(result.status.success(), "{result:?}");
    }
    let pin = fs::read(root.join("tests/verificable_tested.rs")).unwrap();
    let bare = app.cargo(&["test", "--", "--nocapture"], true);
    assert!(bare.contains("test test_source ... ok"), "{bare}");
    assert_eq!(app.log("ordinary").lines().count(), 1);
    let network = app.log("network");
    let threads = app.log("threads");
    assert_eq!(network.lines().count(), 32 * 4);
    assert!(network.contains("(255, 0, 0, 0)")); // loss
    assert!(network.contains("(255, 2, 255, 1)")); // duplicate
    assert_eq!(threads.lines().count(), 32 * 2);
    assert!(threads.contains("Some(false)"));
    assert!(threads.contains("Some(true)"));
    let lock = fs::read(root.join("Cargo.lock")).unwrap();

    let project = app.project(&[], 6);
    agree(&bare, &project, 2);
    assert_eq!(app.log("network"), network);
    assert_eq!(app.log("threads"), threads);
    assert!(!app.dir.path().join("ordinary").exists());
    let tested = target(dst(&project), "delivery");
    assert_eq!(tested["dst"]["seed"], 42);
    assert!(tested["dst"]["rejected"].as_u64().unwrap() > 0);
    assert!(tested["dst"]["duplicates"].as_u64().unwrap() > 0);
    assert_eq!(project["files"].as_array().unwrap().len(), 2);
    assert_eq!(target(&project["files"][0], "count")["status"], "tested");

    // No new registration, even after adding another model. A regular
    // integration test which would fail must not be selected by the CLI.
    app.write(&format!(
        "{SETUP}\nverificable::dst_test!(more, model, Cases::fixed([7u8]), start, observe);"
    ));
    fs::write(
        root.join("tests/unrelated.rs"),
        "compile_error!(\"do not build this target\");",
    )
    .unwrap();
    let extra = app.project(&["--prove", "--cases", "8", "--seed", "23"], 6);
    let suite = dst(&extra);
    assert_eq!(suite["targets"].as_array().unwrap().len(), 3);
    for name in ["delivery", "withdraw", "more"] {
        let run = &target(suite, name)["dst"];
        assert_eq!(run["seed"], 23);
        assert_eq!(run["inputs"], if name == "more" { 1 } else { 8 });
    }
    assert!(!app.dir.path().join("ordinary").exists());
    assert_eq!(app.project(&["src/lib.rs"], 6)["scope"], "file");
    assert!(!root.join("target").exists());
    assert_eq!(fs::read(root.join("Cargo.lock")).unwrap(), lock);
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
    assert_eq!(
        fs::read(root.join("tests/verificable_tested.rs")).unwrap(),
        pin
    );
    assert!(fs::read(root.join(SUITE)).unwrap().starts_with(&original));
}

#[test]
fn both_failures_offer_the_same_exact_replay_and_reject_changes() {
    let app = Consumer::new();
    app.write(&SETUP.replace("if self.arrivals == 0 {", "{"));
    fs::write(app.root.join("tests/fixtures/withdraw.rs"), RACY).unwrap();
    let bare = app.cargo(&["test"], false);
    let failed = app.project(&["--prove"], 7);
    agree(&bare, &failed, 2);
    for name in ["delivery", "withdraw"] {
        let item = target(dst(&failed), name);
        assert_eq!(item["status"], "failed");
        let token = item["failure"]["replay"].as_str().unwrap();
        assert!(bare.contains(&format!("cargo verificable test --dst-replay {token}")));
        let again = app.project(&["--dst-replay", token], 7);
        assert_eq!(again["files"].as_array().unwrap().len(), 1);
        assert_eq!(dst(&again)["targets"].as_array().unwrap().len(), 1);
        let run = &target(dst(&again), name)["dst"];
        let mut expected = item["dst"]["failure"].clone();
        expected["reproduced"] = true.into();
        assert_eq!(run["failure"], expected);
        assert_eq!(run["paths"], 1);
        let altered = format!("{token}00");
        app.project(&["--dst-replay", &altered], 2);
        app.project(&["--dst-replay", token, "src/lib.rs"], 2);
    }
    let token = target(dst(&failed), "delivery")["failure"]["replay"]
        .as_str()
        .unwrap();
    app.write(SETUP);
    app.project(&["--dst-replay", token], 2);
}

#[test]
fn empty_skipped_blocked_and_short_searches_cannot_pass() {
    let app = Consumer::new();
    fs::write(app.root.join("src/lib.rs"), "").unwrap();
    let interrupted = include_str!("dst/interrupted.rs");
    app.write(interrupted);
    let bare = app.cargo(&["test", "--", "--nocapture", "--test-threads=1"], false);
    let project = app.project(&["--prove"], 8);
    agree(&bare, &project, 9);
    let file = dst(&project);
    for (name, expected) in [
        ("blocked", "Blocked"),
        ("steps", "StepLimit"),
        ("paths", "PathLimit"),
        ("budget", "Budget"),
    ] {
        let t = target(file, name);
        assert_eq!(t["status"], "incomplete");
        assert_eq!(t["missing"][0], "dst");
        assert_eq!(t["dst"]["interruption"], expected);
    }
    for (name, status) in [
        ("empty", "empty"),
        ("no_moves", "empty"),
        ("rejected", "exhausted"),
        ("duplicates", "exhausted"),
    ] {
        let t = target(file, name);
        assert_eq!(t["status"], "incomplete");
        assert_eq!(t["dst"]["status"], status);
    }
    assert_eq!(target(file, "accepted")["status"], "tested");
    let never_returns = r#"
fn vanish(_: &u8) -> Counter { std::process::exit(0) }
verificable::dst_test!(missing, model, Cases::fixed([1]), vanish, observe);
verificable::dst_test!(unsupported, threads, Cases::fixed([1]), "fn main() {}",
    |_: &u8| verificable::testing::threads::Input {initial: 1, amounts: vec![1]},
    |_, _| Ok(()));
"#;
    app.write(&format!("{interrupted}\n{never_returns}"));
    let broken = app.project(&[], 3);
    let file = dst(&broken);
    for name in ["missing", "unsupported"] {
        let t = target(file, name);
        assert_eq!(t["status"], "incomplete");
        assert_eq!(t["missing"][0], "dst");
        assert!(t["reason"].is_string());
    }
    let timeout = app.project(&["--timeout", "1"], 124);
    if !timeout["files"].as_array().unwrap().is_empty() {
        assert_eq!(dst(&timeout)["status"], "timeout");
    }
}

#[test]
fn only_selected_packages_and_unconditional_cargo_targets_qualify() {
    let app = Consumer::new();
    let root = &app.root;
    fs::write(root.join("src/lib.rs"), "").unwrap();
    let original = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    for extra in [
        "autotests=false\n",
        "[[test]]\nname='verificable_dst'\nharness=false\n",
        "[[test]]\nname='verificable_dst'\ntest=false\n",
        "[[test]]\nname='verificable_dst'\nedition='2018'\n",
        "[[test]]\nname='verificable_dst'\nrequired-features=['a']\n[features]\na=[]\n",
    ] {
        let manifest =
            original.replace("[dev-dependencies]", &format!("{extra}[dev-dependencies]"));
        fs::write(root.join("Cargo.toml"), &manifest).unwrap();
        let result = app.project(&[], 2);
        assert_eq!(dst(&result)["status"], "input_error");
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            manifest
        );
    }
    fs::write(root.join("Cargo.toml"), &original).unwrap();
    for src in [
        "",
        "#[test] fn plain() {}",
        "#[cfg(any())] verificable::dst_test!(skipped, model, todo!());",
        "verificable::dst_test!(same, model, 0); verificable::dst_test!(same, model, 1);",
    ] {
        app.write(src);
        assert_eq!(dst(&app.project(&[], 2))["status"], "input_error");
        assert_eq!(fs::read_to_string(root.join(SUITE)).unwrap(), src);
    }
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());

    let workspace = app.dir.path();
    fs::create_dir_all(workspace.join("extra/src")).unwrap();
    fs::write(workspace.join("extra/src/lib.rs"), "").unwrap();
    fs::write(
        workspace.join("extra/Cargo.toml"),
        original.replace("consumer", "extra"),
    )
    .unwrap();
    fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nresolver='2'\nmembers=['user project','extra']\ndefault-members=['extra']\n",
    )
    .unwrap();
    let here = app.project(&[], 2);
    assert_eq!(dst(&here)["status"], "input_error");
    let output = command(&["--json"])
        .current_dir(workspace)
        .output()
        .unwrap();
    let default: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(default["files"].as_array().unwrap().len(), 1);
    assert_eq!(default["files"][0]["path"], "extra/src/lib.rs");
    assert!(!workspace.join("Cargo.lock").exists());
}
