//! Black-box regressions with ordinary Cargo tests and no Verificable dependency.
use serde_json::Value;
use std::{fs, process::Command};
use tempfile::TempDir;

struct Project(TempDir);

impl Project {
    fn new(code: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir(root.join("src")).unwrap();
        fs::write(root.join("Cargo.toml"),
            "[package]\nname = \"example_store\"\nversion = \"0.1.0\"\nedition = \"2021\"\n[workspace]\n").unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname = \"example_store\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), code).unwrap();
        Self(dir)
    }

    fn run(&self, args: &[&str], code: i32) -> Value {
        let root = self.0.path();
        let snapshot = || {
            ["Cargo.toml", "Cargo.lock", "src/lib.rs", "build.rs"]
                .map(|p| fs::read(root.join(p)).ok())
        };
        let before = snapshot();
        let result = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["verificable", "fault", "--json"])
            .args(args)
            .current_dir(root)
            .output()
            .unwrap();
        assert_eq!(snapshot(), before);
        assert!(!root.join("target").exists());
        let out = String::from_utf8(result.stdout).unwrap();
        assert_eq!(
            result.status.code(),
            Some(code),
            "{out}\n{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let report: Value = serde_json::from_str(&out).unwrap();
        assert_eq!(report["exit_code"], code);
        report
    }
}

const LOAD: &str = "pub fn load() -> Result<u8, &'static str> { Ok(1) }";
const FAIL: &[&str] = &["--run", "--lib", "--action", "fail"];

#[test]
fn a_build_script_alone_never_reaches_a_site_even_in_a_patch() {
    let project = Project::new(&format!("{LOAD}\n#[test] fn unrelated() {{}}\n"));
    let root = project.0.path();
    fs::write(
        root.join("build.rs"),
        r#"#[path = "src/lib.rs"] mod shared;
fn main() { let _ = shared::load(); }
"#,
    )
    .unwrap();
    fs::write(
        root.join("change.patch"),
        format!("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-previous\n+{LOAD}\n"),
    )
    .unwrap();
    for report in [
        project.run(FAIL, 8),
        project.run(&[FAIL, &["--in-diff", "change.patch"]].concat(), 8),
    ] {
        assert_eq!(report["original_tests"], 1);
        assert_eq!(report["summary"]["not_reached"], 1);
        assert_eq!(report["summary"]["injected"], 0);
        assert_eq!(report["observations"][0]["status"], "not_reached");
        assert_eq!(report["observations"][0]["calls"], 0);
        assert_eq!(report["attempts"], serde_json::json!([]));
    }
}

#[test]
fn the_test_child_gets_the_first_fault_and_the_build_script_gets_none() {
    let project = Project::new(LOAD);
    let root = project.0.path();
    fs::write(
        root.join("build.rs"),
        r#"#[path = "src/lib.rs"] mod shared;
fn main() { assert_eq!(shared::load(), Ok(1)); }
"#,
    )
    .unwrap();
    fs::write(
        root.join("src/main.rs"),
        "fn main() { example_store::load().unwrap(); }",
    )
    .unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    fs::write(
        root.join("tests/client.rs"),
        r#"#[test]
fn client() {
    let child = std::process::Command::new(env!("CARGO_BIN_EXE_example_store")).status().unwrap();
    assert!(child.success());
}
"#,
    )
    .unwrap();
    let report = project.run(&["--run", "--test", "client", "--action", "fail"], 7);
    assert_eq!(report["original_tests"], 1);
    assert_eq!(report["observations"][0]["calls"], 1);
    assert_eq!(report["summary"]["injected"], 1);
    assert_eq!(report["attempts"][0]["nth"], 1);
    assert_eq!(report["attempts"][0]["failed_tests"][0], "suite 1: client");
}

fn switching_callers(selector: &str) -> (Value, String) {
    let dir = tempfile::tempdir().unwrap();
    let log = dir.path().join("rotate.log");
    fs::write(&log, "").unwrap();
    let project = Project::new(&format!(
        r#"{LOAD}
fn call(n: usize) {{
    use std::{{fs, io::Write, sync::OnceLock, thread}};
    static TURN: OnceLock<usize> = OnceLock::new();
    let log = {log:?};
    let turn = *TURN.get_or_init(|| fs::read_to_string(log).unwrap().lines().count());
    if {selector} == n {{
        let result = load();
        let mut file = fs::OpenOptions::new().append(true).open(log).unwrap();
        writeln!(file, "{{}} {{result:?}}", thread::current().name().unwrap()).unwrap();
    }}
}}
#[test] fn alpha() {{ call(0); }}
#[test] fn beta() {{ call(1); }}
"#
    ));
    (project.run(FAIL, 8), fs::read_to_string(log).unwrap())
}

#[test]
fn alternating_top_level_tests_are_unstable_before_injection() {
    let (report, log) = switching_callers("turn % 2");
    assert_eq!(report["original_tests"], 2);
    assert_eq!(report["observations"][0]["status"], "unstable");
    assert_eq!(report["summary"]["attempted"], 0);
    assert_eq!(report["summary"]["injected"], 0);
    assert_eq!(log, "alpha Ok(1)\nbeta Ok(1)\nalpha Ok(1)\nbeta Ok(1)\n");
}

#[test]
fn a_different_top_level_test_cannot_confirm_the_fault() {
    let (report, log) = switching_callers("usize::from(turn >= 4)");
    assert_eq!(report["observations"][0]["status"], "observed");
    assert_eq!(report["attempts"][0]["status"], "unconfirmed");
    assert_eq!(report["summary"]["injected"], 0);
    assert_eq!(log.matches("alpha Ok(1)\n").count(), 4);
    assert_eq!(log.matches("beta Err(").count(), 2);
}

#[test]
fn only_a_consistent_caller_earns_credit_with_multiple_tests() {
    let project = Project::new(&format!(
        "{LOAD}\n#[test] fn worker() {{ let _ = load(); }}\n#[test] fn beta() {{}}\n"
    ));
    let report = project.run(FAIL, 6);
    assert_eq!(report["summary"]["passed"], 1);
    for spawn in [
        "std::thread::spawn(load)",
        r#"std::thread::Builder::new().name("worker".into()).spawn(load).unwrap()"#,
    ] {
        let ambiguous = Project::new(&format!(
            r#"{LOAD}
#[test] fn alpha() {{ let _ = {spawn}.join().unwrap(); }}
#[test] fn beta() {{}}
#[test] #[ignore] fn worker() {{}}
"#
        ));
        let report = ambiguous.run(FAIL, 8);
        assert_eq!(report["original_tests"], 2);
        assert_eq!(report["observations"][0]["status"], "unstable");
        assert_eq!(report["summary"]["attempted"], 0);
    }
}

const PAY: &str = r#"pub fn pay(paid: &mut u32) -> Result<(), &'static str> {
    *paid += 100;
    Ok(())
}
#[test]
fn retry() {
    let mut paid = 0;
    if pay(&mut paid).is_err() {
        pay(&mut paid).unwrap();
    }
    assert_eq!(paid, 100);
}
"#;

#[test]
fn retry_exposes_a_duplicate_payment_only_after_the_lost_success() {
    let project = Project::new(PAY);
    let preview = project.run(&["--list"], 0);
    assert_eq!(preview["status"], "preview");
    assert_eq!(preview["summary"]["discovered"], 1);
    let id = preview["sites"][0]["id"].as_str().unwrap();
    let report = project.run(&["--run", "--lib"], 7);
    assert_eq!(report["original_tests"], 1);
    assert_eq!(report["summary"]["injected"], 2);
    assert_eq!(report["summary"]["passed"], 1);
    assert_eq!(report["summary"]["failed"], 1);
    assert_eq!(report["attempts"][0]["status"], "passed");
    let failure = &report["attempts"][1];
    assert_eq!(failure["id"], id);
    assert_eq!(failure["action"], "lose-response");
    assert_eq!(failure["failed_tests"][0], "suite 1: retry");
    let retry = project.run(
        &[
            "--run",
            "--lib",
            "--id",
            id,
            "--nth",
            "1",
            "--action",
            "lose-response",
        ],
        7,
    );
    assert_eq!(&retry["attempts"][0], failure);
    let fixed = Project::new(&PAY.replace("*paid += 100", "*paid = 100"));
    fixed.run(&["--run", "--id", id], 2);
    let good = fixed.run(&["--run"], 6);
    assert_eq!(good["summary"]["passed"], 2);
    assert_eq!(good["summary"]["incomplete"], 0);
}

#[test]
fn short_write_uses_a_real_prefix_and_a_separate_remainder() {
    let project = Project::new(
        r#"pub struct Buffer(Vec<u8>);
impl std::io::Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> { Ok(()) }
}
#[test]
fn all() {
    use std::io::Write;
    let mut out = Buffer(Vec::new());
    out.write_all(&[1, 2, 3, 4, 5]).unwrap();
    assert_eq!(out.0, [1, 2, 3, 4, 5]);
}
"#,
    );
    let preview = project.run(&[], 0);
    let write = preview["sites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["write"] == true)
        .unwrap();
    let report = project.run(
        &[
            "--run",
            "--id",
            write["id"].as_str().unwrap(),
            "--action",
            "partial-write",
        ],
        6,
    );
    assert_eq!(report["summary"]["injected"], 1);
    assert_eq!(report["attempts"][0]["prefix_bytes"], 2);
}

#[test]
fn no_reach_natural_errors_and_bad_baselines_give_no_success_credit() {
    let project = Project::new(
        r#"pub fn save() -> Result<(), String> { Err(String::from("no storage")) }
pub fn load() -> std::io::Result<u32> { Ok(42) }
#[test]
fn offline() { assert!(save().is_err()); }
"#,
    );
    let report = project.run(&["--run"], 8);
    assert_eq!(report["summary"]["not_reached"], 1);
    assert_eq!(report["summary"]["incomplete"], 2);
    assert_eq!(report["summary"]["attempted"], 0);
    assert!(
        report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .any(|s| s["status"] == "operation_error")
    );
    let failed = Project::new(&PAY.replace("paid, 100", "paid, 200")).run(&["--run"], 8);
    assert_eq!(failed["summary"]["attempted"], 0);
    assert_eq!(failed["original_tests"], 1);
}

#[test]
fn patch_filters_use_current_lines_and_do_not_run_build_scripts() {
    let project = Project::new(PAY);
    let root = project.0.path();
    fs::write(
        root.join("build.rs"),
        "compile_error!(\"preview built a project\");",
    )
    .unwrap();
    let patch = root.join("change.patch");
    let cmd = ["--in-diff", "change.patch"];
    let change = |n, text| {
        fs::write(&patch, format!("diff --git a/src/lib.rs b/src/lib.rs\n--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -{n} +{n} @@\n-previous\n+{text}\n")).unwrap()
    };
    change(2, "    *paid += 100;");
    assert_eq!(project.run(&cmd, 0)["summary"]["discovered"], 1);
    change(7, "    let mut paid = 0;");
    assert_eq!(project.run(&cmd, 0)["summary"]["discovered"], 0);
    change(2, "    *paid += 200;");
    project.run(&cmd, 2);
    project.run(&["--file", "../lib.rs"], 2);
    project.run(&["--file", "build.rs"], 2);
    project.run(&["--run", "--list"], 2);
    project.run(&["--run", "--nth", "0"], 2);
    project.run(&["--limit", "0"], 2);
    project.run(&["--run", "--action", "delay"], 2);
    project.run(&["--run"], 3);
    fs::remove_file(root.join("Cargo.lock")).unwrap();
    project.run(&["--run"], 2);
}

#[test]
fn the_budget_and_the_call_selector_cannot_turn_missing_work_into_a_pass() {
    let project = Project::new(PAY);
    let result = project.run(&["--run", "--limit", "1"], 8);
    assert_eq!(result["summary"]["passed"], 1);
    assert_eq!(result["summary"]["incomplete"], 1);
    let id = result["sites"][0]["id"].as_str().unwrap();
    let missing = project.run(&["--run", "--id", id, "--nth", "2"], 8);
    assert_eq!(missing["observations"][0]["status"], "observed");
    assert_eq!(missing["summary"]["reached"], 1);
    assert_eq!(missing["summary"]["tested"], 0);
    assert_eq!(missing["summary"]["incomplete"], 1);
    assert_eq!(missing["notes"].as_array().unwrap().len(), 1);
    assert_eq!(missing["summary"]["attempted"], 0);
    assert_eq!(missing["summary"]["injected"], 0);
}

#[test]
fn an_async_boundary_counts_natural_errors_but_only_injects_on_a_success() {
    let project = Project::new(
        r#"pub async fn try_save(active: bool) -> Result<u8, &'static str> {
    if !active { return Err("offline"); }
    Ok(9)
}
#[test]
fn serial() {
    use std::{future::Future, pin::pin, task::{Context, Poll, Waker}};
    let mut cx = Context::from_waker(Waker::noop());
    assert_eq!(pin!(try_save(false)).poll(&mut cx), Poll::Ready(Err("offline")));
    assert_eq!(pin!(try_save(true)).poll(&mut cx), Poll::Ready(Ok(9)));
}
"#,
    );
    let preview = project.run(&[], 0);
    let id = preview["sites"][0]["id"].as_str().unwrap();
    let observed = project.run(&["--run", "--id", id, "--nth", "2", "--action", "fail"], 7);
    assert_eq!(observed["observations"][0]["calls"], 2);
    assert_eq!(observed["observations"][0]["successful"], 1);
    assert_eq!(observed["attempts"][0]["nth"], 2);
    let rejected = project.run(&["--run", "--id", id, "--nth", "1", "--action", "fail"], 8);
    assert_eq!(rejected["summary"]["attempted"], 0);
}

#[test]
fn a_timeout_is_never_a_reproduced_failure() {
    let project = Project::new(&PAY.replace(
        "let mut paid = 0;",
        "std::thread::sleep(std::time::Duration::from_secs(4)); let mut paid = 0;",
    ));
    let result = project.run(&["--run", "--timeout", "1"], 124);
    assert_eq!(result["summary"]["injected"], 0);
    assert_eq!(result["status"], "timeout");
}
