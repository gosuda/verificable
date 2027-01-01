//! Exercise the combined driver as a consumer. Cargo, generated tests and
//! fault injections are real. Only mutation discovery uses a fixed empty list.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

struct Project {
    dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(source: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("workspace");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), source).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        Self { dir, root }
    }

    fn cmd(&self) -> Command {
        self.command("check")
    }

    fn command(&self, verb: &str) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        cmd.current_dir(&self.root)
            .env_remove("VERIFICABLE_CHECK_ACTIVE")
            .env_remove("CARGO_TARGET_DIR")
            .env("VERIFICABLE_INCREMENTAL_DIR", self.dir.path().join("cache"))
            .env("CARGO_NET_OFFLINE", "true")
            .args(["verificable", verb]);
        cmd
    }

    #[cfg(unix)]
    fn without_proof_tools(&self) -> Command {
        self.isolated("check")
    }

    #[cfg(unix)]
    fn isolated(&self, verb: &str) -> Command {
        use std::{env, os::unix::fs::PermissionsExt};
        let dir = self.dir.path();
        let backend = dir.join("cargo-mutants");
        fs::write(
            &backend,
            r#"#!/bin/sh
case "$*" in
    "mutants --version"|"--version") echo 'cargo-mutants 27.1.0' ;;
    "mutants --list --json --no-config"*) echo "$*" >> "$LOG"; echo '[]' ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(backend, fs::Permissions::from_mode(0o700)).unwrap();
        let rustc = Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap();
        assert!(rustc.status.success());
        let bin = PathBuf::from(String::from_utf8(rustc.stdout).unwrap().trim()).join("bin");
        let path = env::var_os("PATH").unwrap();
        let tools = env::split_paths(&path).filter(|p| !p.join("cargo-hax").exists());
        let mut cmd = self.command(verb);
        cmd.env("CARGO_HOME", dir.join("home"))
            .env("VERIFICABLE_TEST_ENV", "LOG")
            .env("LOG", dir.join("list.txt"))
            .env(
                "PATH",
                env::join_paths([dir.to_owned(), bin].into_iter().chain(tools)).unwrap(),
            );
        cmd
    }
}

fn report(cmd: &mut Command, code: i32) -> Value {
    let out = cmd.arg("--json").output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let data: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(data["command"], "check");
    assert_eq!(data["schema"], "verificable.check.v1");
    assert_eq!(data["exit_code"], code);
    assert_eq!(data["verified"], false);
    assert_eq!(data["file_verified"], false);
    data
}

#[test]
fn invalid_inputs_and_nested_cargo_cannot_launch_a_campaign() {
    let p = Project::new("compile_error!(\"not called\");");
    for args in [
        &["--timeout", "0"][..],
        &["--timeout", "86401"],
        &["--seed", "1", "--seed", "2"],
        &["--limit", "0"],
        &["--cases", "0"],
        &["--in-diff", "Cargo.toml"],
        &["--incremental", "--fresh"],
    ] {
        let result = report(p.cmd().args(args), 2);
        assert_eq!(result["status"], "input_error");
    }
    let data = report(p.cmd().env("VERIFICABLE_CHECK_ACTIVE", "1"), 2);
    assert!(data["error"].as_str().unwrap().contains("recursively"));
    assert!(!p.root.join("Cargo.lock").exists());
}

#[test]
fn cargo_failures_stop_all_five_methods() {
    let p = Project::new("#[test] fn before() { panic!(\"test-only diagnostic\"); }");
    let result = report(&mut p.cmd(), 7);
    assert_eq!(result["cargo"]["failed_tests"][0], "suite 1: before");
    assert_eq!(result["methods"].as_object().unwrap().len(), 5);
    for method in result["methods"].as_object().unwrap().values() {
        assert_eq!(method["status"], "skipped");
        assert_eq!(method["reasons"][0], "cargo test did not pass");
        assert_eq!(method["evidence"].as_array().unwrap().len(), 0);
        assert_eq!(method["elapsed_ms"], 0);
    }
    assert!(!result.to_string().contains("test-only diagnostic"));

    fs::write(
        p.root.join("src/lib.rs"),
        "compile_error!(\"not a test failure\");",
    )
    .unwrap();
    let result = report(&mut p.cmd(), 3);
    assert_eq!(result["cargo"]["status"], "tool_error");
    assert_eq!(result["methods"]["mutation"]["status"], "skipped");
}

#[test]
fn the_shared_budget_includes_cargo() {
    let p = Project::new(
        "#[test] fn slow() { std::thread::sleep(std::time::Duration::from_secs(60)); }",
    );
    let result = report(p.cmd().args(["--timeout", "1"]), 124);
    assert_eq!(result["timed_out"], true);
    assert_eq!(result["cargo"]["exit_code"], 124);
    assert_eq!(result["methods"]["fault"]["status"], "skipped");
}

#[cfg(unix)]
#[test]
fn a_counterexample_survives_a_missing_prover_and_does_not_skip_the_campaigns() {
    let source = "pub fn keep(n:u8)->u8{n}\npub fn broken(n:i8)->i8{n+1}\n\
                  pub fn save()->Result<u8,String>{ Ok(1) }\n\
                  #[test] fn exercise(){ let _ = save(); }\n";
    let p = Project::new(source);
    let data = report(
        p.without_proof_tools()
            .args(["--fresh", "--limit", "2", "--seed", "42", "--cases", "256"]),
        7,
    );
    assert_eq!(data["scope"], "workspace");
    assert_eq!(data["cargo"]["tests"], 1);
    assert_eq!(data["incremental"]["mode"], "refresh");
    let methods = &data["methods"];
    assert_eq!(methods["proof"]["skipped"], 1, "{methods}");
    assert_eq!(methods["proof"]["passed"], 0);
    assert!(
        methods["proof"]["evidence"][0]["targets"][0]["reason"]
            .as_str()
            .unwrap()
            .contains("cargo-hax")
    );
    assert_eq!(methods["property"]["failed"], 1, "{methods}");
    assert_eq!(methods["simulation"]["status"], "skipped");
    assert_eq!(methods["fault"]["passed"], 2, "{methods}");
    assert_eq!(methods["mutation"]["status"], "skipped", "{methods}");
    assert!(
        fs::read_to_string(p.dir.path().join("list.txt"))
            .unwrap()
            .contains("--workspace")
    );
    assert_eq!(
        fs::read_to_string(p.root.join("src/lib.rs")).unwrap(),
        source
    );
}

#[cfg(unix)]
#[test]
fn a_shared_deadline_preserves_the_requested_budget_across_baselines() {
    let p = Project::new("pub fn same(n:i8)->i8{n}\n#[test] fn smoke(){assert_eq!(same(1),1);}\n");
    let trial = |seconds| {
        let data = report(
            p.without_proof_tools()
                .args(["--incremental", "--timeout", seconds]),
            8,
        );
        assert_eq!(data["cargo"]["tests"], 1);
        assert_eq!(data["methods"]["property"]["passed"], 1, "{data}");
        data["incremental"]["units"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["method"] == "pbt" && row["name"] == "same")
            .unwrap()["status"]
            .clone()
    };
    assert_eq!(trial("900"), "executed");
    assert_eq!(trial("900"), "reused");
    assert_eq!(trial("901"), "executed");
}

#[cfg(unix)]
#[test]
fn a_changed_conditional_module_cannot_disappear_from_a_partial_check() {
    let p = Project::new(
        "#[cfg(unix)] pub mod platform;\npub mod plain;\n#[test] fn t(){ assert_eq!(plain::id(1),1); }\n",
    );
    let diff = p.dir.path().join("proposal.diff");
    let mut patch = String::new();
    for (name, line) in [
        ("platform", "pub fn inc(n:i8)->i8 { n+1 }"),
        ("plain", "pub fn id(n:i8)->i8 { n }"),
    ] {
        let path = format!("src/{name}.rs");
        fs::write(p.root.join(&path), format!("{line}\n")).unwrap();
        patch.push_str(&format!(
            "--- a/{path}\n+++ b/{path}\n@@ -1 +1 @@\n-old\n+{line}\n"
        ));
    }
    fs::write(&diff, patch).unwrap();
    let data = report(p.without_proof_tools().arg("--in-diff").arg(&diff), 8);
    let methods = &data["methods"];
    assert_eq!(methods["property"]["passed"], 1, "{methods}");
    for method in ["proof", "property"] {
        let m = &methods[method];
        assert_eq!(m["skipped"], 1, "{m}");
        let row = m["evidence"].as_array().unwrap().last().unwrap();
        assert_eq!(row["path"], "src/platform.rs");
        assert_eq!(row["status"], "skipped");
        assert_eq!(
            row["reason"],
            "changed Rust source outside project discovery"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_changed_helper_includes_callers_across_the_same_file_in_a_non_default_member() {
    let p = Project::new("pub fn other(n:u8)->u8{ n }\n");
    fs::write(p.root.join("Cargo.toml"),"[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n[workspace]\nmembers=['sub']\ndefault-members=['.']\n").unwrap();
    let member = p.root.join("sub");
    fs::create_dir_all(member.join("src")).unwrap();
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname='sub'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    let source = "pub fn keep(n:u8)->u8{n}\npub fn forward(n:u8)->u8{keep(n)}\npub fn relay(n:u8)->u8{forward(n)}\npub fn unrelated(n:u8)->u8{n}\n";
    fs::create_dir_all(member.join("tests")).unwrap();
    fs::write(member.join("tests/smoke.rs"), "#[test] fn smoke(){}\n").unwrap();
    fs::write(member.join("src/lib.rs"), source).unwrap();
    let patch = p.dir.path().join("patch.diff");
    let write = |line: &str| {
        fs::write(
            &patch,
            format!("--- a/sub/src/lib.rs\n+++ b/sub/src/lib.rs\n@@ -1 +1 @@\n-old\n+{line}\n"),
        )
        .unwrap()
    };
    write(source.lines().next().unwrap());
    let data = report(p.without_proof_tools().arg("--in-diff").arg(&patch), 8);
    assert_eq!(data["scope"], "diff");
    assert_eq!(data["cargo"]["tests"], 1);
    let methods = &data["methods"];
    let rows = &methods["proof"]["evidence"];
    assert_eq!(rows[0]["path"], "sub/src/lib.rs");
    let names = rows[0]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["name"].as_str().unwrap())
        .collect::<Vec<_>>();
    assert_eq!(names, ["keep", "forward", "relay"]);
    assert_eq!(methods["property"]["skipped"], 0);
    assert!(
        fs::read_to_string(p.dir.path().join("list.txt"))
            .unwrap()
            .contains("--in-diff")
    );
    write("pub fn keep(n:u8)->u8{0}");
    let data = report(p.without_proof_tools().arg("--in-diff").arg(&patch), 2);
    assert_eq!(data["methods"]["fault"]["exit_code"], 2);
    assert_eq!(
        fs::read_to_string(p.dir.path().join("list.txt"))
            .unwrap()
            .lines()
            .count(),
        1
    );
}

#[cfg(unix)]
#[test]
fn the_fault_row_itself_can_resume_after_the_combined_limit() {
    let p = Project::new(
        "pub fn save()->Result<u8,String>{ Ok(1) }\n#[test] fn exercise(){ let _=save(); }\n",
    );
    let data = report(p.without_proof_tools().args(["--limit", "1"]), 8);
    let fault = &data["methods"]["fault"]["evidence"][0];
    assert!(fault.get("incremental").is_none());
    assert_eq!(fault["resume"]["checkpointed"], true, "{fault}");
    assert_eq!(fault["summary"]["remaining"], 1);
    let path = p.dir.path().join("fault.json");
    fs::write(&path, fault.to_string()).unwrap();
    let out = p
        .isolated("fault")
        .args(["--run", "--workspace", "--json", "--resume"])
        .arg(&path)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(6), "{out:?}");
    let resumed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(resumed["summary"]["passed"], 2);
    assert_eq!(resumed["resume"]["restored_attempts"], 1);
}
