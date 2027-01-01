//! Only discovery is synthetic. Each real libtest records the copy it ran in.
#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    collections::BTreeSet, env, fs, os::unix::fs::PermissionsExt, path::PathBuf, process::Command,
};
use tempfile::TempDir;

const SOURCE: &str = r#"pub fn cap(input: u8) -> u8 {
    input.min(1)
}

#[test]
fn private_detector() {
    use std::io::Write;
    let mut log = std::fs::OpenOptions::new().append(true)
        .open(std::env::var_os("RUNS").unwrap()).unwrap();
    writeln!(log, "{}{} {}", cap(0), cap(2), std::env::current_dir().unwrap().display()).unwrap();
    assert_eq!(cap(2), 1, "private diagnosis");
}
"#;

struct Project {
    dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(edits: &[u8]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::write(root.join("src/lib.rs"), SOURCE).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        fs::write(
            root.join("Cargo.lock"),
            "version = 4\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
        )
        .unwrap();
        let rows: Vec<_> = edits.iter().map(|v| {
            let label = format!("replace cap -> u8 with {v}");
            json!({
                "name": format!("src/lib.rs:2:5: {label}"), "package":"sample", "file":"src/lib.rs",
                "function":{"function_name":"cap", "return_type":"-> u8",
                    "span":{"start":{"line":1,"column":1},"end":{"line":3,"column":2}}},
                "genre":"FnValue", "replacement":v.to_string(),
                "span":{"start":{"line":2,"column":5},"end":{"line":2,"column":17}},
                "diff":format!("--- src/lib.rs\n+++ {label}\n@@ -2 +2 @@\n-    input.min(1)\n+    {v} /* ~ changed by cargo-mutants ~ */\n")
            })
        }).collect();
        fs::write(dir.path().join("listing"), Value::Array(rows).to_string()).unwrap();
        fs::write(dir.path().join("version"), "cargo-mutants 27.1.0").unwrap();
        let backend = dir.path().join("cargo-mutants");
        fs::write(
            &backend,
            r#"#!/bin/sh
echo "$*" >> "$CONTROL/backend"
case "$*" in
    "mutants --version"|"--version") cat "$CONTROL/version" ;;
    "mutants --list --json --no-config"*) cat "$CONTROL/listing" ;;
    *) exit 1 ;;
esac
"#,
        )
        .unwrap();
        fs::set_permissions(backend, fs::Permissions::from_mode(0o700)).unwrap();
        Self { dir, root }
    }

    fn run(&self, flags: &[&str], exit: i32, expected: &[&str]) -> Value {
        self.run_with(flags, exit, expected, "1")
    }

    fn run_with(&self, flags: &[&str], exit: i32, expected: &[&str], strict: &str) -> Value {
        let dir = self.dir.path();
        let path = env::var_os("PATH").unwrap();
        let search = std::iter::once(dir.to_owned()).chain(env::split_paths(&path));
        fs::write(dir.join("runs"), "").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(&self.root)
            .env("PATH", env::join_paths(search).unwrap())
            .env("VERIFICABLE_INCREMENTAL_DIR", dir.join("cache"))
            .env("VERIFICABLE_TEST_ENV", "CONTROL,STRICT,RUNS")
            .env("CONTROL", dir)
            .env("STRICT", strict)
            .env("RUNS", dir.join("runs"))
            .args(["verificable", "mutate", "--json"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(exit), "{flags:?} {output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["exit_code"], exit);
        let log = fs::read_to_string(dir.join("runs")).unwrap();
        let mut copies = BTreeSet::new();
        let runs: Vec<_> = log
            .lines()
            .map(|line| {
                let (kind, path) = line.split_once(' ').unwrap();
                assert!(copies.insert(path), "repeated the same copy: {path}");
                kind
            })
            .collect();
        assert_eq!(runs, expected, "{flags:?} {report}");
        report
    }
}

const CAUGHT: &[&str] = &["01", "01", "00", "00"];

fn counts(report: &Value, reused: usize, executed: usize, bypassed: usize) {
    let info = &report["incremental"];
    assert_eq!(info["schema"], 1);
    let units = info["units"].as_array().unwrap();
    assert_eq!(units.len(), reused + executed + bypassed);
    for (status, expected) in [
        ("reused", reused),
        ("executed", executed),
        ("bypassed", bypassed),
    ] {
        assert_eq!(info[status], expected, "{report}");
        assert_eq!(
            units.iter().filter(|u| u["status"] == status).count(),
            expected
        );
    }
    for unit in units {
        assert_eq!(unit["method"], "mutate");
        assert!(
            report["mutants"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == unit["name"])
        );
    }
}

fn check_cache(dir: &std::path::Path) {
    for entry in fs::read_dir(dir).unwrap() {
        let file = entry.unwrap().path();
        if file.is_dir() {
            check_cache(&file);
        } else {
            let bytes = fs::read(file).unwrap();
            let record = String::from_utf8_lossy(&bytes);
            for private in [
                "private_detector",
                "private diagnosis",
                "input.min(1)",
                "first diff",
            ] {
                assert!(!record.contains(private));
            }
        }
    }
}

#[test]
fn repeated_ci_sample_skips_all_four_trials_but_rediscovers_and_checks_the_diff() {
    let p = Project::new(&[0]);
    let dir = p.dir.path();
    fs::write(dir.join("patch"), "first diff").unwrap();
    let flags = [
        "--incremental",
        "--suggest",
        "--in-diff",
        "../patch",
        "--limit",
        "5",
    ];
    let cold = p.run(&flags, 0, CAUGHT);
    counts(&cold, 0, 1, 0);
    assert_eq!(
        cold["mutants"][0]["failed_tests"],
        json!(["private_detector"])
    );
    let warm = p.run(&flags, 0, &[]);
    counts(&warm, 1, 0, 0);
    check_cache(&dir.join("cache"));
    assert_eq!(warm["summary"], cold["summary"]);
    assert_eq!(warm["mutants"][0]["suggestion"]["status"], "unavailable");
    let backend = fs::read_to_string(dir.join("backend")).unwrap();
    assert_eq!(backend.matches("mutants --list").count(), 2);
    assert!(backend.matches("mutants --version").count() >= 2);
    fs::copy(dir.join("patch"), dir.join("relocated")).unwrap();
    let mut relocated = flags;
    relocated[3] = "../relocated";
    counts(&p.run(&relocated, 0, &[]), 1, 0, 0);
    fs::write(dir.join("patch"), "different diff").unwrap();
    counts(&p.run(&flags, 0, CAUGHT), 0, 1, 0);
    let mut refresh = flags;
    refresh[0] = "--fresh";
    let fresh = p.run(&refresh, 0, CAUGHT);
    counts(&fresh, 0, 1, 0);
    assert_eq!(fresh["incremental"]["mode"], "refresh");
    counts(&p.run(&flags, 0, &[]), 1, 0, 0);
    counts(&p.run(&flags[1..], 0, &[]), 1, 0, 0);
    let list = p.run(&["--incremental", "--list"], 0, &[]);
    assert!(list["baseline"].is_null());
    counts(&list, 0, 0, 0);
    fs::write(dir.join("listing"), "[").unwrap();
    assert_eq!(p.run(&flags, 3, &[])["status"], "tool_error");
    fs::write(dir.join("version"), "wrong version").unwrap();
    assert!(p.run(&flags, 3, &[])["backend"].is_null());
}

#[test]
fn a_reused_report_can_be_compared_but_cannot_skip_prior_report_validation() {
    let p = Project::new(&[0]);
    p.run(&["--fresh", "--lib"], 0, CAUGHT);
    let mut previous = p.run(&["--incremental", "--lib"], 0, &[]);
    let path = p.dir.path().join("before.json");
    fs::write(&path, previous.to_string()).unwrap();
    let compare = ["--incremental", "--lib", "--compare", "../before.json"];
    let current = p.run(&compare, 0, CAUGHT);
    counts(&current, 0, 0, 1);
    assert_eq!(current["comparison"]["comparable"], 1);
    previous["mutants"][0]["failed_tests"] = json!([]);
    fs::write(path, previous.to_string()).unwrap();
    let invalid = p.run(&compare, 2, &[]);
    assert_eq!(invalid["status"], "input_error");
    assert!(invalid["comparison"].is_null());
}

#[test]
fn disagreeing_trials_and_unsupported_observers_never_satisfy_a_repeat() {
    let p = Project::new(&[0]);
    let lib = p.root.join("src/lib.rs");
    let unstable = SOURCE.replace(
        "    assert_eq!",
        r#"    let runs = std::env::var_os("RUNS").unwrap();
    if std::fs::read_to_string(runs).unwrap().lines().count() == 4 { return; }
    assert_eq!"#,
    );
    fs::write(&lib, unstable).unwrap();
    for _ in 0..2 {
        let report = p.run(&["--incremental", "--lib"], 8, CAUGHT);
        counts(&report, 0, 1, 0);
        assert_eq!(report["summary"]["unstable"], 1);
    }

    fs::write(lib, SOURCE).unwrap();
    let manifest = p.root.join("Cargo.toml");
    let package = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, format!("{package}[lib]\nedition='2024'\n")).unwrap();
    p.run(&["--incremental", "--lib"], 0, CAUGHT);
    for _ in 0..2 {
        let report = p.run(&["--incremental", "--lib", "--pbt", "--lean"], 8, CAUGHT);
        counts(&report, 0, 0, 1);
        assert_eq!(report["mutants"][0]["status"], "caught");
        for observer in ["pbt", "lean"] {
            assert_eq!(
                report["mutants"][0][observer]["baseline"]["status"],
                "unsupported"
            );
        }
    }
}

#[test]
fn only_the_caught_edit_is_reusable_in_a_mixed_run() {
    let p = Project::new(&[0, 1]);
    let flags = ["--incremental", "--lib"];
    let list = p.run(&["--list"], 0, &[]);
    let first_zero = list["mutants"][0]["name"].as_str().unwrap().ends_with('0');
    let (a, b) = if first_zero {
        ("00", "11")
    } else {
        ("11", "00")
    };
    let all = ["01", "01", a, a, b, b];
    let cold = p.run(&flags, 7, &all);
    counts(&cold, 0, 2, 0);
    let warm = p.run(&flags, 7, &["01", "01", "11", "11"]);
    counts(&warm, 1, 1, 0);
    assert_eq!(warm["summary"]["caught"], 1);
    assert_eq!(warm["summary"]["missed"], 1);
    assert_eq!(warm["summary"]["score"], 0.5);

    // A test-only edit keeps both mutation IDs but invalidates both results.
    let stronger = SOURCE.replace(
        "    assert_eq!",
        "    assert_eq!(cap(0), 0);\n    assert_eq!",
    );
    fs::write(p.root.join("src/lib.rs"), stronger).unwrap();
    let updated = p.run(&flags, 0, &all);
    counts(&updated, 0, 2, 0);
    for i in 0..2 {
        assert_eq!(updated["mutants"][i]["id"], cold["mutants"][i]["id"]);
    }
    counts(&p.run(&flags, 0, &[]), 2, 0, 0);
}

#[test]
fn changing_a_compiled_assertion_invalidates_a_caught_edit() {
    let p = Project::new(&[0]);
    let source = SOURCE.replace(
        "assert_eq!(cap(2)",
        r#"if env!("STRICT") != "1" { return; }
    assert_eq!(cap(2)"#,
    );
    fs::write(p.root.join("src/lib.rs"), source).unwrap();
    let flags = ["--lib"];
    counts(&p.run_with(&flags, 0, CAUGHT, "1"), 0, 1, 0);
    counts(&p.run_with(&flags, 0, &[], "1"), 1, 0, 0);
    let missed = p.run_with(&flags, 7, CAUGHT, "0");
    counts(&missed, 0, 1, 0);
    assert_eq!(missed["status"], "missed");
}

#[test]
fn scope_lockfile_copied_fixtures_and_changed_tests_invalidate_a_hit() {
    let p = Project::new(&[0]);
    let flags = ["--incremental", "--lib"];
    counts(&p.run(&flags, 0, CAUGHT), 0, 1, 0);
    counts(&p.run(&flags, 0, &[]), 1, 0, 0);
    counts(&p.run(&["--incremental"], 0, CAUGHT), 0, 1, 0);
    fs::write(p.root.join("fixture.bin"), [0, 255]).unwrap();
    counts(&p.run(&flags, 0, CAUGHT), 0, 1, 0);
    let lock = p.root.join("Cargo.lock");
    let contents = fs::read_to_string(&lock).unwrap();
    fs::write(&lock, format!("{contents}# changed\n")).unwrap();
    counts(&p.run(&flags, 0, CAUGHT), 0, 1, 0);
    fs::remove_file(&lock).unwrap();
    counts(&p.run(&flags, 0, CAUGHT), 0, 0, 1);
    fs::write(&lock, contents).unwrap();
    fs::write(
        p.root.join("src/lib.rs"),
        SOURCE.replace("cap(2), 1", "cap(2), 2"),
    )
    .unwrap();
    for _ in 0..2 {
        let failed = p.run(&flags, 8, &["01", "01"]);
        assert_eq!(failed["status"], "baseline_failed");
        assert_eq!(failed["summary"]["not_run"], 1);
        assert_eq!(failed["incremental"]["reused"], 0);
    }
}
