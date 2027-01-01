//! Save the fault report and its private checkpoint outside the workspace.
use serde_json::Value;
use std::{fs, process::Command};
use tempfile::TempDir;

const LIMITED: &[&str] = &["--workspace", "--limit", "1"];
const RESUME: &[&str] = &["--resume", "../first.json"];

fn project(member: &str, test: &str) -> TempDir {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("workspace");
    let package = root.join("crates/alpha");
    fs::create_dir_all(package.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!("[workspace]\nresolver='2'\nmembers=['{member}']\n"),
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version=4\n[[package]]\nname='alpha'\nversion='0.1.0'\n",
    )
    .unwrap();
    fs::write(
        package.join("Cargo.toml"),
        "[package]\nname='alpha'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(
        package.join("src/lib.rs"),
        format!(
            "pub fn a() -> Result<(), String> {{ Ok(()) }}\n\
             pub fn b() -> Result<(), String> {{ Ok(()) }}\n\
             #[test] fn t() {{ {test} let _ = b(); }}\n"
        ),
    )
    .unwrap();
    temp
}

fn run(temp: &TempDir, args: &[&str], strict: [&str; 2], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(temp.path().join("workspace"))
        .env("CARGO_HOME", temp.path().join("cargo"))
        .env("VERIFICABLE_INCREMENTAL", "on")
        .env("VERIFICABLE_INCREMENTAL_DIR", temp.path().join("cache"))
        .env("VERIFICABLE_TEST_ENV", "STRICT,STRICT_OS")
        .env("STRICT", strict[0])
        .env("STRICT_OS", strict[1])
        .args([
            "verificable",
            "fault",
            "--run",
            "--action",
            "fail",
            "--timeout",
            "600",
            "--json",
        ])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(
        output.status.code(),
        Some(code),
        "{args:?} {strict:?} {output:?}"
    );
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["exit_code"], code);
    report
}

fn save(temp: &TempDir, code: i32) -> Value {
    let first = run(temp, LIMITED, ["1", "1"], code);
    assert_eq!(first["resume"]["checkpointed"], true, "{first}");
    assert_eq!(first["summary"]["unobserved"], 1);
    fs::write(temp.path().join("first.json"), first.to_string()).unwrap();
    first
}

fn reject(temp: &TempDir, strict: [&str; 2]) {
    let rejected = run(temp, RESUME, strict, 2);
    assert_eq!(rejected["summary"]["attempted"], 0);
    assert_eq!(rejected["original_tests"], 0);
    assert!(rejected["notes"][0].as_str().unwrap().contains("changed"));
}

fn restore(temp: &TempDir, first: &Value, code: i32) {
    let resumed = run(temp, RESUME, ["1", "1"], code);
    assert_eq!(resumed["resume"]["restored_attempts"], 1);
    assert_eq!(resumed["attempts"][0], first["attempts"][0]);
    assert_eq!(resumed["summary"]["tested"], 2);
    assert_eq!(resumed["summary"]["incomplete"], 0);
}

#[test]
fn trailing_commas_keep_both_literal_environment_reads_in_the_checkpoint() {
    let temp = project(
        "crates/alpha",
        r#"if std::env::var("STRICT",).unwrap() == "1"
            && std::env::var_os(r"STRICT_OS", /* flag */).unwrap() == "1" { a().unwrap() }"#,
    );
    let first = save(&temp, 7);
    assert_eq!(first["summary"]["failed"], 1);
    reject(&temp, ["0", "1"]);
    reject(&temp, ["1", "0"]);
    let fresh = run(&temp, &["--workspace", "--fresh"], ["0", "1"], 8);
    assert_eq!(fresh["summary"]["not_reached"], 1);
    assert_eq!(fresh["summary"]["failed"], 0);
    restore(&temp, &first, 7);
}

#[test]
fn member_prefix_glob_allows_resume_only_with_matching_inputs() {
    let temp = project(
        "crates/a*",
        r#"if include_str!("../flag") == "1" { let _ = a(); }"#,
    );
    let flag = temp.path().join("workspace/crates/alpha/flag");
    fs::write(&flag, "1").unwrap();
    let first = save(&temp, 8);
    restore(&temp, &first, 6);
    fs::write(&flag, "0").unwrap();
    reject(&temp, ["1", "1"]);
    fs::write(&flag, "1").unwrap();
    restore(&temp, &first, 6);
}
