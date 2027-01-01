//! Synthetic discovery only. All program builds, property checks and
//! selected unit tests run against disposable Cargo libraries.
#![cfg(unix)]

use serde_json::{Value, json};
use std::{
    env, fs,
    os::unix::fs::PermissionsExt,
    path::{Path, PathBuf},
    process::Command,
};
use tempfile::TempDir;

const CAP: &str = "pub fn cap(input: u8) -> u8 {
    input.min(1)
}

#[test]
fn caps_two() {
    let input = 2u8;
    let amount = cap(input);
    assert_eq!(amount, 1);
    assert!(amount <= input);
}
";

fn executable(path: &Path, script: &str) {
    fs::write(path, script).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct Project {
    dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(source: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("project");
        fs::create_dir_all(root.join("src")).unwrap();
        let dependency = if source.contains("hax_lib::") {
            "[dependencies]\nhax-lib='=0.5.1'\n"
        } else {
            ""
        };
        fs::write(
            root.join("Cargo.toml"),
            format!("[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n{dependency}"),
        )
        .unwrap();
        fs::write(root.join("src/lib.rs"), source).unwrap();

        // List just one real FnValue change. Contract attributes are part
        // of the function span. Leave all the tests out of the edit.
        let (function, _) = source.split_once("\n}").unwrap();
        let line = function.lines().count();
        let old = function.lines().last().unwrap();
        let label = "replace cap -> u8 with 1";
        let listing = json!([{
            "name": format!("src/lib.rs:{line}:5: {label}"),
            "file": "src/lib.rs", "package": "sample",
            "function": {
                "function_name": "cap", "return_type": "-> u8",
                "span": {"start": {"line":1,"column":1}, "end": {"line":line+1,"column":2}}
            },
            "genre": "FnValue", "replacement": "1",
            "span": {"start": {"line":line,"column":5}, "end": {"line":line,"column":old.len()+1}},
            "diff": format!("--- src/lib.rs\n+++ {label}\n@@ -{line} +{line} @@\n-{old}\n+    1 /* ~ changed by cargo-mutants ~ */\n")
        }]);
        executable(
            &dir.path().join("cargo-mutants"),
            &format!(
                r#"#!/bin/sh
case "$*" in
    "mutants --version") echo 'cargo-mutants 27.1.0' ;;
    "mutants --list --json --no-config"*) cat <<'JSON'
{listing}
JSON
    ;;
    *) exit 2 ;;
esac
"#
            ),
        );
        Self { dir, root }
    }

    fn command(&self) -> Command {
        let path = env::var_os("PATH").unwrap();
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        cmd.args(["verificable", "mutate"])
            .current_dir(&self.root)
            .env(
                "PATH",
                env::join_paths(
                    std::iter::once(self.dir.path().to_owned()).chain(env::split_paths(&path)),
                )
                .unwrap(),
            );
        let wrapper = self.dir.path().join("replay-cargo");
        if wrapper.exists() {
            cmd.env("CARGO", wrapper)
                .env("VERIFICABLE_TEST_ENV", "TEST_CARGO,CONTROL")
                .env("TEST_CARGO", env!("CARGO"))
                .env("CONTROL", self.dir.path());
        }
        cmd
    }

    fn json(&self, flags: &[&str], exit: i32) -> Value {
        let before = fs::read(self.root.join("src/lib.rs")).unwrap();
        let output = self.command().arg("--json").args(flags).output().unwrap();
        assert_eq!(output.status.code(), Some(exit), "{flags:?} {output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["exit_code"], exit);
        assert_eq!(report["verified"], false);
        assert_eq!(report["file_verified"], false);
        assert_eq!(fs::read(self.root.join("src/lib.rs")).unwrap(), before);
        assert!(!self.root.join("target").exists());
        assert!(!self.root.join("Cargo.lock").exists());
        report
    }
}

// Exercise the replay boundary after a genuine PBT violation. Change only
// the fresh Cargo copy, never the source used for discovery or sampling.
#[test]
fn an_unstable_second_run_a_build_error_and_a_panic_are_inconclusive() {
    for (fault, reason, attempts) in [
        ("unstable", "disagree", 4),
        ("compile", "build", 3),
        ("panic", "panic", 3),
    ] {
        let project = Project::new(CAP);
        let script = r#"#!/bin/sh
set -eu
case " $* " in
    *" --exact "*)
        echo "$*" >> "$CONTROL/selected"
        if grep -q '^    1$' src/lib.rs; then
            case FAULT in
                unstable)
                    if [ -e "$CONTROL/first" ]; then
                        sed 's/^    1$/    input.min(1)/' src/lib.rs > fixed.rs
                        mv fixed.rs src/lib.rs
                    fi
                    : > "$CONTROL/first"
                    ;;
                compile) echo 'compile_error!("not an assertion");' >> src/lib.rs ;;
                panic)
                    sed 's/^    1$/    panic!("cap returned 1")/' src/lib.rs > panic.rs
                    mv panic.rs src/lib.rs
                    ;;
            esac
        fi
        ;;
esac
exec "$TEST_CARGO" "$@"
"#;
        executable(
            &project.dir.path().join("replay-cargo"),
            &script.replace("FAULT", fault),
        );
        let report = project.json(&["--lib", "--suggest"], 7);
        let row = &report["mutants"][0];
        assert_eq!(row["status"], "missed");
        let suggestion = &row["suggestion"];
        assert_eq!(suggestion["status"], "incomplete", "{fault} {suggestion}");
        assert!(
            suggestion["reason"].as_str().unwrap().contains(reason),
            "{fault} {suggestion}"
        );
        assert!(suggestion.get("code").is_none());
        let log = fs::read_to_string(project.dir.path().join("selected")).unwrap();
        assert_eq!(log.lines().count(), attempts);
        assert!(
            log.lines()
                .all(|line| line.contains(" --lib ") && line.contains(" --exact verificable_cap_"))
        );
    }
}

#[test]
fn suggestions_are_opt_in_and_cannot_run_during_a_listing() {
    let p = Project::new(CAP);
    for flags in [["--list", "--suggest"], ["--suggest", "--suggest"]] {
        assert_eq!(p.json(&flags, 2)["status"], "input_error");
    }
    assert!(
        p.json(&["--list"], 0)["mutants"][0]
            .get("suggestion")
            .is_none()
    );
    let failing = Project::new(&CAP.replace("amount, 1", "amount, 0"));
    let report = failing.json(&["--suggest", "--lib"], 8);
    assert_eq!(report["status"], "baseline_failed");
    assert_eq!(report["mutants"][0]["status"], "not_run");
    assert_eq!(report["mutants"][0]["suggestion"]["status"], "incomplete");
}

#[test]
fn the_exact_suggestion_changes_only_the_survivor_after_manual_adoption() {
    let project = Project::new(CAP);
    fs::write(project.dir.path().join("code.diff"), "").unwrap();
    let flags = [
        "--lib",
        "--in-diff",
        "../code.diff",
        "--package",
        "sample",
        "--limit",
        "1",
    ];
    let plain = project.json(&flags, 7);
    let mut before = project.json(&[&flags[..], &["--suggest"]].concat(), 7);
    fs::write(project.dir.path().join("before.json"), before.to_string()).unwrap();
    assert_eq!(before["summary"]["score"], 0.0);
    let row = &mut before["mutants"][0];
    let id = row["id"].clone();
    let suggestion = row.as_object_mut().unwrap().remove("suggestion").unwrap();
    assert_eq!(before, plain);
    assert_eq!(suggestion["status"], "confirmed");
    assert_eq!(suggestion["input"], json!({"input": "0"}));
    assert_eq!(
        suggestion["basis"],
        json!({
            "kind": "assertion", "file": "src/lib.rs", "line": 10,
            "column": 5, "expression": "assert!(amount <= input)"
        })
    );
    assert_eq!(suggestion["property"], "result <= input");
    assert_eq!(suggestion["original_inputs"], 256);
    assert_eq!(suggestion["original_passes"], 2);
    assert_eq!(suggestion["mutant_failures"], 2);
    let code = suggestion["code"].as_str().unwrap();
    assert!(code.contains("#[test]") && code.contains("let input = 0u8;"));
    assert_eq!(code.matches("crate::cap(").count(), 1);
    assert!(!code.contains("min("));
    fs::write(project.root.join("src/lib.rs"), format!("{CAP}\n{code}")).unwrap();
    let after = project.json(
        &[&flags[..], &["--compare", "../before.json", "--suggest"]].concat(),
        0,
    );
    assert_eq!(after["summary"]["score"], 1.0);
    assert_eq!(after["comparison"]["newly_caught"], json!([id]));
    assert_eq!(
        after["mutants"][0]["failed_tests"],
        json!([suggestion["test"]])
    );
    assert_eq!(after["mutants"][0]["suggestion"]["status"], "unavailable");
    assert!(after["mutants"][0]["suggestion"].get("code").is_none());
}

#[test]
fn a_postcondition_supplies_a_rule_and_the_guard_survives_replay() {
    let source = "#[hax_lib::requires(input < 255)]
#[hax_lib::ensures(|r| r > input)]
pub fn cap(input: u8) -> u8 {
    input + 1
}
#[test]
fn zero() { assert_eq!(cap(0), 1); }
";
    let project = Project::new(source);
    let result = project.json(&["--lib", "--suggest"], 7);
    let proposal = &result["mutants"][0]["suggestion"];
    assert_eq!(proposal["status"], "confirmed", "{proposal}");
    assert_eq!(proposal["original_inputs"], 255);
    assert_eq!(proposal["basis"]["kind"], "hax_lib::ensures");
    assert_eq!(proposal["basis"]["line"], 2);
    assert_eq!(proposal["basis"]["requires"], "input < 255");
    assert_eq!(proposal["input"], json!({"input":"1"}));
    let code = proposal["code"].as_str().unwrap();
    assert!(code.contains("assert!(input < 255)"));
    assert!(code.contains("assert!(r > input,"));
}

#[test]
fn an_example_a_repeated_call_and_a_copy_of_wrong_code_supply_no_rule() {
    // A cap at one should never increase zero. The copied max assertion
    // accepts the same bug. Returning one still passes this example.
    let wrong = CAP
        .replace("input.min(1)", "input.max(1)")
        .replace("2u8", "0u8");
    for assertion in [
        "",
        "assert_eq!(amount, cap(input));",
        "assert_eq!(amount, input.max(1));",
    ] {
        let project = Project::new(&wrong.replace("assert!(amount <= input);", assertion));
        let report = project.json(&["--lib", "--suggest"], 7);
        let row = &report["mutants"][0];
        assert_eq!(row["status"], "missed");
        assert_eq!(row["suggestion"]["status"], "unavailable");
        assert!(
            row["suggestion"]["reason"]
                .as_str()
                .unwrap()
                .contains("independent")
        );
        assert!(row["suggestion"].get("code").is_none());
    }
}

#[test]
fn a_relation_that_fails_on_other_original_inputs_cannot_be_promoted() {
    // input=2 passes, but cap(1) < 1 is false even before mutation.
    let project = Project::new(&CAP.replace("amount <= input", "amount < input"));
    let result = project.json(&["--lib", "--suggest"], 7);
    let proposal = &result["mutants"][0]["suggestion"];
    assert_eq!(proposal["status"], "unavailable");
    assert!(proposal["reason"].as_str().unwrap().contains("original"));
    assert!(proposal.get("code").is_none());
}

#[test]
fn integration_test_filters_and_multiple_packages_do_not_widen_the_replay() {
    let p = Project::new(CAP);
    fs::create_dir(p.root.join("tests")).unwrap();
    fs::write(
        p.root.join("tests/basic.rs"),
        "#[test] fn two() { assert_eq!(sample::cap(2), 1); }",
    )
    .unwrap();
    let filtered = p.json(&["--test", "basic", "--suggest"], 7);
    let hold = &filtered["mutants"][0]["suggestion"];
    assert_eq!(hold["status"], "unavailable");
    assert!(hold["reason"].as_str().unwrap().contains("--test"));
    let manifest = p.root.join("Cargo.toml");
    fs::write(
        &manifest,
        format!(
            "{}\n[workspace]\nmembers=['other']\n",
            fs::read_to_string(&manifest).unwrap()
        ),
    )
    .unwrap();
    fs::create_dir_all(p.root.join("other/src")).unwrap();
    fs::write(
        p.root.join("other/Cargo.toml"),
        "[package]\nname='other'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    fs::write(p.root.join("other/src/lib.rs"), CAP).unwrap();
    let ambiguous = p.json(&["--lib", "--workspace", "--suggest"], 7);
    let hold = &ambiguous["mutants"][0]["suggestion"];
    assert_eq!(hold["status"], "unavailable");
    assert!(hold["reason"].as_str().unwrap().contains("--package"));
}
