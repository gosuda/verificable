//! Exercise the real Cargo test binaries, capture, plan numbering and resume.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

struct Project {
    dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(packages: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        let mut lock = String::from("version=4\n");
        for (name, source) in packages {
            let member = root.join(name);
            fs::create_dir_all(member.join("src")).unwrap();
            let package = format!("name='{name}'\nversion='0.1.0'\n");
            fs::write(
                member.join("Cargo.toml"),
                format!("[package]\n{package}edition='2021'\n"),
            )
            .unwrap();
            fs::write(member.join("src/lib.rs"), source).unwrap();
            lock.push_str(&format!("[[package]]\n{package}"));
        }
        let members: Vec<_> = packages.iter().map(|p| p.0).collect();
        fs::write(
            root.join("Cargo.toml"),
            format!("[workspace]\nresolver='2'\nmembers={members:?}\n"),
        )
        .unwrap();
        fs::write(root.join("Cargo.lock"), lock).unwrap();
        Self { dir, root }
    }

    fn run(&self, args: &[&str], code: i32) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(&self.root)
            .env("CARGO_HOME", self.dir.path().join("cargo"))
            .env("VERIFICABLE_INCREMENTAL_DIR", self.dir.path().join("cache"))
            .args(["verificable", "fault", "--run", "--workspace", "--json"])
            .args(["--incremental", "--timeout", "600"])
            .args(args)
            .output()
            .unwrap();
        assert!(!self.root.join("target").exists());
        assert_eq!(
            output.status.code(),
            Some(code),
            "{args:?} {} {}",
            String::from_utf8_lossy(&output.stderr),
            String::from_utf8_lossy(&output.stdout[..output.stdout.len().min(2000)]),
        );
        assert!(output.stdout.len() <= 16 * 1024 * 1024 + 1);
        let result: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["exit_code"], code);
        result
    }
}

#[test]
fn more_than_1024_successes_keep_every_plan_and_the_late_call_on_resume() {
    let project = Project::new(&[(
        "alpha",
        r#"pub fn load(i: usize) -> Result<(), &'static str> {
    if i == 1 { Err("natural") } else { Ok(()) }
}
#[test] fn many() {
    for i in 1..=1026 { let _ = load(i); }
}"#,
    )]);
    let full = project.run(&["--limit", "1"], 8);
    assert_eq!(full["observations"][0]["calls"], 1026);
    assert_eq!(full["observations"][0]["successful"], 1025);
    assert_eq!(full["summary"]["planned"], 2050);
    assert_eq!(full["attempts"][0]["nth"], 2);
    assert_eq!(full["attempts"][0]["status"], "passed");
    let remaining = full["remaining"].as_array().unwrap();
    assert_eq!(remaining.len(), 2049);
    for (i, plan) in remaining.iter().enumerate() {
        assert_eq!(plan["nth"], 2 + i.div_ceil(2));
        assert_eq!(plan["action"], ["lose-response", "fail"][i % 2]);
    }
    let id = full["sites"][0]["id"].as_str().unwrap();
    let last = ["--id", id, "--nth", "1026"];
    let first = project.run(&[&last[..], &["--limit", "1"]].concat(), 8);
    assert_eq!(first["attempts"][0]["nth"], 1026);
    assert_eq!(first["attempts"][0]["action"], "fail");
    assert_eq!(first["remaining"][0], remaining[2048]);
    assert_eq!(first["resume"]["checkpointed"], true);
    fs::write(project.dir.path().join("prior.json"), first.to_string()).unwrap();
    let resumed = project.run(&[&last[..], &["--resume", "../prior.json"]].concat(), 6);
    assert_eq!(resumed["resume"]["restored_attempts"], 1);
    assert_eq!(resumed["observations"], full["observations"]);
    assert_eq!(resumed["summary"]["passed"], 2);
    assert_eq!(resumed["attempts"][1]["nth"], 1026);
    assert_eq!(resumed["attempts"][1]["action"], "lose-response");
    assert!(resumed["remaining"].as_array().unwrap().is_empty());
}

#[test]
fn a_matching_test_name_in_another_package_does_not_hide_a_repeated_failure() {
    let project = Project::new(&[
        (
            "alpha",
            "pub fn a() -> Result<(), String> { Ok(()) }\n#[test] fn t() { a().unwrap(); }",
        ),
        ("beta", "#[test] fn t() {}"),
    ]);
    let report = project.run(&[], 7);
    assert_eq!(report["original_tests"], 2);
    assert_eq!(report["observations"][0]["status"], "observed");
    assert_eq!(report["observations"][0]["calls"], 1);
    assert_eq!(report["summary"]["reached"], 1);
    assert_eq!(report["summary"]["tested"], 1);
    assert_eq!(report["summary"]["failed"], 2);
    assert_eq!(report["summary"]["incomplete"], 0);
    for attempt in report["attempts"].as_array().unwrap() {
        assert_eq!(attempt["failed_tests"][0], "suite 1: t");
    }
}

fn switching_suites(selector: &str) -> Value {
    let project = Project::new(&[("alpha", "pub fn a() -> Result<(), String> { Ok(()) }")]);
    let tests = project.root.join("alpha/tests");
    let log = project.dir.path().join("turns");
    fs::create_dir(&tests).unwrap();
    for index in 0..2 {
        fs::write(
            tests.join(format!("client{index}.rs")),
            format!(
                r#"#[test] fn t() {{
    use std::io::Write;
    let mut log = std::fs::OpenOptions::new().create(true).append(true).open({log:?}).unwrap();
    let turn = log.metadata().unwrap().len() / 2;
    log.write_all(b"+").unwrap();
    if {selector} == {index} {{ let _ = alpha::a(); }}
}}"#
            ),
        )
        .unwrap();
    }
    let report = project.run(&["--action", "fail"], 8);
    assert_eq!(report["original_tests"], 2);
    assert_eq!(report["summary"]["injected"], 0);
    assert_eq!(report["incremental"]["stored"], 0);
    report
}

#[test]
fn alternating_binaries_with_the_same_label_do_not_confirm_an_observation_or_fault() {
    let alternating = switching_suites("turn % 2");
    assert_eq!(alternating["observations"][0]["status"], "unstable");
    assert_eq!(alternating["summary"]["attempted"], 0);
    let switched = switching_suites("u64::from(turn >= 4)");
    assert_eq!(switched["observations"][0]["status"], "observed");
    assert_eq!(switched["attempts"][0]["status"], "unconfirmed");
}
