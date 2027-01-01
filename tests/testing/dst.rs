//! Real consumers only. The CLI must never run this crate's whole test suite.
use super::*;
use std::path::PathBuf;

#[cfg(feature = "tokio")]
mod async_scenarios;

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

// A different scenario in the same run may have printed a replay token.
// Only surface the known thread stage on an unexpected exit.
fn stage(output: &Output) -> &'static str {
    let text = String::from_utf8_lossy(&output.stdout);
    ["thread-source", "thread-build", "threads"]
        .into_iter()
        .find(|name| text.contains(&format!("DST simulation failed during {name}")))
        .unwrap_or("no thread stage reported")
}

impl Consumer {
    fn new() -> Self {
        Self::with_features(&[])
    }

    fn with_features(features: &[&str]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("user project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir_all(root.join("tests/fixtures")).unwrap();
        let manifest = format!(
            "[package]\nname='consumer'\nversion='0.1.0'\nedition='2021'\n[dev-dependencies]\nverificable={{path={DEP:?},features={features:?}}}\n"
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
        assert_eq!(output.status.success(), success, "{}", stage(&output));
        String::from_utf8(output.stdout).unwrap()
    }

    fn project(&self, args: &[&str], code: i32) -> Value {
        let output = command(args)
            .arg("--json")
            .current_dir(&self.root)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{}", stage(&output));
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["exit_code"], code);
        assert_eq!(value["verified"], false);
        value
    }
}

#[test]
fn thread_compiler_errors_report_the_stage_without_private_output() {
    let app = Consumer::new();
    fs::write(app.root.join("src/lib.rs"), "").unwrap();
    fs::write(
        app.root.join("tests/fixtures/withdraw.rs"),
        RACY.replace("fn main()", "fn main() -> bool /* private_source_marker */"),
    )
    .unwrap();
    app.write(
        r#"
use verificable::testing::{cases::Cases, threads::Input};
verificable::dst_test!(broken, threads, Cases::fixed([()]), {
    assert!(std::env::var_os("CARGO_REGISTRY_TOKEN").is_none());
    eprintln!("dst1-private-test-output");
    include_str!("fixtures/withdraw.rs")
}, |_| Input { initial: 1, amounts: vec![1, 1] }, |_, _| Ok(()));
"#,
    );
    app.cargo(&["generate-lockfile"], true);
    let output = command(&["--json", "--verbose"])
        .current_dir(&app.root)
        .env("CARGO_REGISTRY_TOKEN", "private_credential_marker")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{}", stage(&output));
    assert_eq!(stage(&output), "thread-source");
    let project: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(project["verified"], false);
    let test = target(dst(&project), "broken");
    assert_eq!(test["status"], "incomplete");
    assert_eq!(test["missing"][0], "dst");
    assert!(String::from_utf8_lossy(&output.stderr).contains("thread-source"));
    for bytes in [&output.stdout, &output.stderr] {
        let text = String::from_utf8_lossy(bytes);
        for marker in [
            "private_source_marker",
            "private_credential_marker",
            "dst1-private-test-output",
        ] {
            assert!(!text.contains(marker));
        }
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
        let method = if record["engine"] == "tokio" {
            "pbt"
        } else {
            "dst"
        };
        assert_eq!(item["methods"][0]["name"], method);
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
    let target_dir = root.join("target");
    assert!(!target_dir.exists());
    let bare = app.cargo(&["test", "--", "--show-output"], true);
    // Some Cargo builds ignore CARGO_TARGET_DIR even for bare cargo test.
    // Set aside only its output before checking that the CLI creates none.
    if target_dir.exists() {
        fs::rename(&target_dir, app.dir.path().join("bare-target")).unwrap();
    }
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
    assert_eq!(project["seed_scope"], "default");
    agree(&bare, &project, 2);
    assert_eq!(app.log("network"), network);
    assert_eq!(app.log("threads"), threads);
    assert!(!app.dir.path().join("ordinary").exists());
    let tested = target(dst(&project), "delivery");
    assert_eq!(dst(&project)["seed"], 42);
    assert_eq!(tested["requires"], true);
    assert_eq!(tested["generation"], "filter");
    assert_eq!(tested["dst"]["probes"], 0);
    assert_eq!(tested["dst"]["seed"], 42);
    assert!(tested["dst"]["rejected"].as_u64().unwrap() > 0);
    assert!(tested["dst"]["duplicates"].as_u64().unwrap() > 0);
    assert_eq!(project["files"].as_array().unwrap().len(), 2);
    assert_eq!(target(&project["files"][0], "count")["status"], "tested");

    // No new registration, even after adding another model. A regular
    // integration test which would fail must not be selected by the CLI.
    app.write(&format!(
        r#"{SETUP}
verificable::dst_test!(more, model, Cases::fixed([7u8]), start, observe);
verificable::dst_test!(guided, threads,
    verificable::requires!(|n: u64, a: u64| n > 0 && n < 200 && a == 200 - n),
    include_str!("fixtures/withdraw.rs"),
    |&(initial, a)| threads::Input {{ initial, amounts: vec![a, a] }}, check);
"#
    ));
    fs::write(
        root.join("tests/unrelated.rs"),
        "compile_error!(\"do not build this target\");",
    )
    .unwrap();
    let extra = app.project(&["--prove", "--cases", "8", "--seed", "23"], 6);
    assert_eq!(extra["seed"], 23);
    assert!(extra.get("seed_scope").is_none());
    let suite = dst(&extra);
    assert_eq!(suite["targets"].as_array().unwrap().len(), 4);
    for name in ["delivery", "withdraw", "more", "guided"] {
        let run = &target(suite, name)["dst"];
        assert_eq!(run["seed"], 23);
        assert_eq!(run["inputs"], if name == "more" { 1 } else { 8 });
    }
    let guided = target(suite, "guided");
    assert_eq!(guided["generation"], "direct");
    assert_eq!(guided["dst"]["generation"], "direct");
    assert_eq!(guided["dst"]["probes"], 6);
    assert_eq!(guided["methods"][0]["guided"], guided["dst"]["attempts"]);
    assert_eq!(
        guided["methods"][0]["attempts"].as_u64().unwrap(),
        guided["dst"]["attempts"].as_u64().unwrap() + 6
    );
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
    let broken = SETUP.replace("if self.arrivals == 0 {", "{");
    app.write(&format!(
        r#"{broken}
verificable::dst_test!(wide, model, Cases::fixed([(u128::MAX, i128::MIN)]),
    |_| start(&1), observe);
verificable::dst_test!(large, model, Cases::fixed(["x".repeat(4 * 1024 * 1024)]).seed(31),
    |_| start(&1), observe);
"#
    ));
    fs::write(app.root.join("tests/fixtures/withdraw.rs"), RACY).unwrap();
    let bare = app.cargo(&["test"], false);
    let failed = app.project(&["--prove"], 7);
    agree(&bare, &failed, 4);
    let large = target(dst(&failed), "large");
    assert_eq!(large["status"], "failed");
    assert_eq!(large["dst"]["seed"], 31);
    assert_eq!(large["dst"]["inputs"], 1);
    assert_eq!(large["dst"]["failure"]["input_bytes"], 4 * 1024 * 1024 + 2);
    assert_eq!(large["dst"]["failure"]["input_truncated"], true);
    for failure in [&large["failure"], &large["dst"]["failure"]] {
        assert_eq!(failure.get("replay"), Some(&Value::Null));
        assert_eq!(failure["replay_available"], false);
    }
    let wide = target(dst(&failed), "wide");
    let text = format!("[{},{}]", u128::MAX, i128::MIN);
    assert_eq!(wide["dst"]["failure"]["input"], text);
    assert_eq!(wide["failure"]["input"]["case"], text);
    for name in ["delivery", "withdraw", "wide"] {
        let item = target(dst(&failed), name);
        assert_eq!(item["status"], "failed");
        let token = item["failure"]["replay"].as_str().unwrap();
        assert!(bare.contains(&format!("cargo verificable test --dst-replay {token}")));
        let again = app.project(&["--dst-replay", token], 7);
        assert_eq!(again["seed"], item["dst"]["seed"]);
        assert_eq!(dst(&again)["seed"], item["dst"]["seed"]);
        assert!(again.get("seed_scope").is_none());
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
    agree(&bare, &project, 10);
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
    let pressure = target(file, "pressure");
    assert_eq!(pressure["status"], "tested");
    assert_eq!(pressure["dst"]["status"], "sampled");
    assert_eq!(pressure["dst"]["inputs"], 40);
    assert_eq!(pressure["dst"]["paths"], 2560);
    assert_eq!(pressure["dst"]["samples"], 520);
    assert_eq!(pressure["dst"]["seeded_samples"], 440);
    assert_eq!(pressure["dst"]["seeded_starts"], 440);
    let never_returns = r#"
fn vanish(_: &u8) -> Counter { std::process::exit(0) }
verificable::dst_test!(missing, model, Cases::fixed([1]), vanish, observe);
verificable::dst_test!(unsupported, threads, Cases::fixed([1]), "fn main() {}",
    |_: &u8| verificable::testing::threads::Input {initial: 1, amounts: vec![1]},
    |_, _| Ok(()));
verificable::dst_test!(invalid_condition, model,
    verificable::requires!(|n: u8| n.checked_add(1).unwrap() > 0), start, observe);

struct Threshold(u64);
impl Model for Threshold {
    type Id = u8;
    type Failure = ();
    fn runnable(&self) -> Option<Vec<u8>> { (self.0 > 21).then(|| vec![0]) }
    fn step(&mut self, _: u8) -> Result<(), ()> { Err(()) }
}
// The guided probes visit 20, 60, 21 and 59. Shrinking the failure at
// 60 tries 21 safely, then reaches the unchecked midpoint.
verificable::dst_test!(shrink_error, model,
    verificable::requires!(|n: u64| (20..=60).contains(&n) && {
        assert_ne!(n, 40);
        true
    }).with(Config { cases: 2, attempts: 2, ..Config::default() }),
    |&n| Threshold(n), |t| t.0);
"#;
    app.write(&format!("{interrupted}\n{never_returns}"));
    let broken = app.project(&[], 3);
    let file = dst(&broken);
    for name in [
        "missing",
        "unsupported",
        "invalid_condition",
        "shrink_error",
    ] {
        let t = target(file, name);
        assert_eq!(t["status"], "incomplete");
        assert_eq!(t["missing"][0], "dst");
        assert!(t["reason"].is_string());
    }
    let panic = &target(file, "invalid_condition")["dst"];
    assert_eq!(panic["status"], "error");
    assert_eq!(panic["paths"], 0);
    assert_eq!(panic["inputs"], 0);
    assert!(panic["probes"].as_u64().unwrap() > 0);
    let shrink = target(file, "shrink_error");
    assert_eq!(shrink["dst"]["status"], "error");
    assert_eq!(shrink["dst"]["probes"], 8);
    assert_eq!(shrink["dst"]["paths"], 2);
    assert_eq!(shrink["dst"]["failure"]["input"], 60);
    assert!(shrink["failure"]["replay"].is_string());
    assert!(
        panic["error"]
            .as_str()
            .unwrap()
            .contains("precondition panicked")
    );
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
    fs::remove_file(root.join(SUITE)).unwrap();
    let declared = format!("{original}\n[[test]]\nname='verificable_dst'\npath='{SUITE}'\n");
    fs::write(root.join("Cargo.toml"), declared).unwrap();
    assert_eq!(dst(&app.project(&[], 2))["status"], "input_error");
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

#[cfg(unix)]
#[test]
fn a_custom_cargo_keeps_its_dst_build_and_cannot_bypass_home_checks() {
    use std::os::unix::fs::PermissionsExt;

    let app = Consumer::new();
    fs::write(app.root.join("src/lib.rs"), "").unwrap();
    let home = app.dir.path().join("cache");
    fs::create_dir(&home).unwrap();
    let wrapper = app.dir.path().join("project-cargo");
    let log = wrapper.with_extension("log");
    fs::write(
        &wrapper,
        r#"#!/bin/sh
set -eu
test -z "${CARGO_REGISTRY_TOKEN+x}${PRIVATE_VALUE+x}${HTTPS_PROXY+x}"
case "$1" in
    metadata) exec cargo "$@" ;;
    --version)
        case "$0" in */cargo) exit 97 ;; esac
        echo "cargo 1.102.0 (huacnlee/cargo 0.103.0-6)" ;;
    test)
        test "$CARGO_NET_OFFLINE" = true
        test "$RUSTC_WRAPPER" = ""
        test "$RUSTFLAGS" = "-Coverflow-checks=yes"
        echo "$1" >> "$0.log"
        exit 101 ;;
    *) exit 97 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&wrapper, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |selected: &std::path::Path, args: &[&str]| {
        let result = command(args)
            .current_dir(&app.root)
            .env("CARGO", selected)
            .env("CARGO_HOME", "../cache")
            .env("CARGO_REGISTRY_TOKEN", "private-value")
            .env("HTTPS_PROXY", "https://proxy.invalid")
            .env("PRIVATE_VALUE", "private-value")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(3), "{result:?}");
        for stream in [&result.stdout, &result.stderr] {
            assert!(!String::from_utf8_lossy(stream).contains("private-value"));
        }
        result
    };
    for file in ["config", "config.toml"] {
        let config = home.join(file);
        fs::write(&config, "[env]\nMODEL = 'private-value'").unwrap();
        let reason = String::from_utf8(run(&wrapper, &["--fresh"]).stderr).unwrap();
        assert!(
            reason.contains(&format!("$CARGO_HOME/{file} sets `env`")),
            "{reason}"
        );
        assert!(reason.contains("CARGO_HOME"), "{reason}");
        assert!(!log.exists());
        fs::remove_file(config).unwrap();
    }
    fs::write(
        home.join("config.toml"),
        "[build]\nrustc-wrapper='/nonexistent'",
    )
    .unwrap();
    // A failed --version probe is not a build diagnostic.
    let named = app.dir.path().join("cargo");
    fs::copy(&wrapper, &named).unwrap();
    let relative = PathBuf::from("../project-cargo");
    for selected in [&wrapper, &named, &relative] {
        let output = run(selected, &["--fresh", "--json"]);
        let report = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(dst(&report)["error"]["stage"], "dst-build");
        let log = app.root.join(selected).with_extension("log");
        assert_eq!(fs::read_to_string(&log).unwrap(), "test\n");
        fs::remove_file(log).unwrap();
    }
    assert!(!app.root.join("Cargo.lock").exists());
    assert!(!app.root.join("target").exists());
}

#[cfg(unix)]
#[test]
fn read_only_workspace_respects_lockfile_edition_and_pending_proofs() {
    use std::os::unix::fs::PermissionsExt;

    let app = Consumer::new();
    let root = &app.root;
    let workspace = app.dir.path();
    fs::write(
        workspace.join("Cargo.toml"),
        "[workspace]\nresolver='2'\nmembers=['user project']\n[workspace.package]\nedition='2018'\n",
    ).unwrap();
    let manifest = format!(
        "[package]\nname='consumer'\nversion='0.1.0'\nedition.workspace=true\n[dev-dependencies]\nv={{package='verificable',path={DEP:?}}}\n"
    );
    fs::write(root.join("Cargo.toml"), &manifest).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn half(x:u8) -> u8 { x/2 }").unwrap();
    fs::write(
        root.join("build.rs"),
        r#"
fn main() {
    for key in ["NOT_FOR_THE_MODEL", "CARGO_REGISTRY_TOKEN", "CARGO_HTTP_PROXY", "HTTPS_PROXY",
                "SSH_AUTH_SOCK"] {
        assert!(std::env::var_os(key).is_none(), "{key}");
    }
    let flags = std::env::var("CARGO_ENCODED_RUSTFLAGS").unwrap();
    assert!(flags.contains("-Coverflow-checks=yes"), "{flags}");
    assert_eq!(std::env::var("CARGO_NET_OFFLINE").unwrap(), "true");
}
"#,
    )
    .unwrap();
    app.write(r#"
use v::testing::{cases::Cases, threads::{Input, Execution}};
fn check(input: &Input, path: &Execution) -> Result<(), String> {
    assert!(std::env::var_os("NOT_FOR_THE_MODEL").is_none());
    assert!(!std::path::Path::new("Cargo.toml").exists());
    println!("verificable dst {{}}");
    if path.states.last().unwrap().value != input.initial {
        return Err("unexpected debit".into());
    }
    Ok(())
}
fn rejected() -> Cases<'static, Input> {
    Cases::fixed([Input { initial: 12, amounts: vec![16, 19] }])
}
v::dst_test!(alice, threads, rejected().seed(2), include_str!("fixtures/withdraw.rs"), Clone::clone, check);
v::dst_test!(bob, threads, rejected().seed(3), include_str!("fixtures/withdraw.rs"), Clone::clone, check);
"#);
    let lock = workspace.join("Cargo.lock");
    let missing = app.project(&[], 3);
    assert_eq!(dst(&missing)["error"]["stage"], "dst-build");
    assert!(!lock.exists());
    app.cargo(&["generate-lockfile"], true);
    let before = fs::read(&lock).unwrap();
    fs::write(root.join("Cargo.toml"), manifest.replace("0.1.0", "0.1.1")).unwrap();
    assert_eq!(dst(&app.project(&[], 3))["status"], "tool_error");
    assert_eq!(fs::read(&lock).unwrap(), before);
    fs::write(root.join("Cargo.toml"), &manifest).unwrap();

    // Simulate the shared Cargo even on hosts using stock Cargo. It can
    // discover the project, but must never build inside this workspace.
    let shared = workspace.join("cargo");
    fs::write(
        &shared,
        r#"#!/bin/sh
case "$1" in
    metadata) exec cargo "$@" ;;
    --version) echo 'cargo 1.102.0 (huacnlee/cargo 0.103.0-6, https://huacnlee.github.io/cargo/)' ;;
    *) exit 97 ;;
esac
"#,
    )
    .unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o755)).unwrap();

    // Restore permissions before checking any results so TempDir can clean up.
    let paths = [
        workspace.to_owned(),
        root.clone(),
        root.join("tests"),
        root.join("src"),
        root.join("tests/fixtures"),
        root.join("Cargo.toml"),
        root.join(SUITE),
        lock.clone(),
    ];
    let permissions = paths
        .each_ref()
        .map(|p| fs::metadata(p).unwrap().permissions());
    for path in &paths {
        fs::set_permissions(
            path,
            fs::Permissions::from_mode(if path.is_dir() { 0o555 } else { 0o444 }),
        )
        .unwrap();
    }
    let output = command(&["--json"])
        .current_dir(workspace)
        .env("CARGO", &shared)
        .env("CARGO_REGISTRY_TOKEN", "private-value")
        .env("CARGO_HTTP_PROXY", "https://proxy.invalid")
        .env("HTTPS_PROXY", "https://proxy.invalid")
        .env("SSH_AUTH_SOCK", "private-value")
        .env("CARGO_ENCODED_RUSTFLAGS", "--invalid-test-flag")
        .env("NOT_FOR_THE_MODEL", "secret")
        .output();
    for (path, original) in paths.iter().zip(permissions) {
        fs::set_permissions(path, original).unwrap();
    }
    let output = output.unwrap();
    assert_eq!(output.status.code(), Some(8), "{output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["verified"], false);
    assert_eq!(
        target(&report["files"][0], "half")["status"],
        "proof_required"
    );
    let suite = &report["files"][1];
    assert_eq!(suite["path"], format!("user project/{SUITE}"));
    assert_eq!(suite["edition"], "2018");
    assert_eq!(suite["status"], "tested");
    for summary in [&report, suite] {
        assert_eq!(summary["seed"], 0);
        assert_eq!(summary["seed_scope"], "default");
    }
    assert_eq!(target(suite, "alice")["dst"]["seed"], 2);
    assert_eq!(target(suite, "bob")["dst"]["seed"], 3);
    assert_eq!(fs::read(&lock).unwrap(), before);
    assert_eq!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        manifest
    );
    assert!(!workspace.join("target").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn a_package_workspace_root_cannot_hide_a_default_members_dst_failure() {
    let mut app = Consumer::new();
    let root = &app.root;
    let member = root.join("nested");
    let manifest = fs::read_to_string(root.join("Cargo.toml")).unwrap();
    let workspace = format!("{manifest}\n[workspace]\nresolver='2'\nmembers=['nested']\n");
    fs::write(
        root.join("Cargo.toml"),
        format!("{workspace}default-members=['nested']\n"),
    )
    .unwrap();
    fs::create_dir_all(member.join("src")).unwrap();
    fs::create_dir_all(member.join("tests")).unwrap();
    fs::write(
        member.join("Cargo.toml"),
        manifest.replace("consumer", "nested"),
    )
    .unwrap();
    fs::write(member.join("src/lib.rs"), "").unwrap();
    fs::write(
        member.join(SUITE),
        r#"
use verificable::testing::{cases::Cases, schedule::Model};
struct Member;
impl Model for Member {
    type Id = u8;
    type Failure = &'static str;
    fn runnable(&self) -> Option<Vec<u8>> { Some(vec![1]) }
    fn step(&mut self, _: u8) -> Result<(), Self::Failure> { Err("member violation") }
}
verificable::dst_test!(member, model, Cases::fixed([true]).seed(31), |_| Member, |_| ());
"#,
    )
    .unwrap();
    let bare = app.cargo(&["test"], false);
    let project = app.project(&["--prove"], 7);
    assert_eq!(project["files"].as_array().unwrap().len(), 2);
    let suite = &project["files"][1];
    assert_eq!(suite["path"], format!("nested/{SUITE}"));
    let failure = &target(suite, "member")["dst"];
    assert_eq!(failure["package"], "nested");
    assert!(bare.contains(&format!("verificable dst {failure}")));
    assert!(!app.dir.path().join("ordinary").exists());

    // Without an explicit default the root package is the default again.
    // An invocation inside its member must still select that member.
    fs::write(root.join("Cargo.toml"), workspace).unwrap();
    app.root = member;
    let local = app.project(&[], 7);
    assert_eq!(&target(dst(&local), "member")["dst"], failure);
}
