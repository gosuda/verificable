//! Exercise the installed bytes, including the self-contained GitHub script.
use serde_json::Value;
use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::TempDir;

const WORKFLOW: &str = ".github/workflows/verificable-checks.yml";
const MANIFEST: &str = "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n";

fn git(root: &Path, args: &[&str]) -> String {
    let output = Command::new("git")
        .current_dir(root)
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE")
        .env_remove("GIT_INDEX_FILE")
        .env_remove("GIT_COMMON_DIR")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env(
            "GIT_CONFIG_GLOBAL",
            if cfg!(windows) { "NUL" } else { "/dev/null" },
        )
        .args([
            "-c",
            "user.name=Sample",
            "-c",
            "user.email=sample@example.org",
        ])
        .args(args)
        .output()
        .unwrap();
    assert!(output.status.success(), "{args:?} {output:?}");
    String::from_utf8(output.stdout).unwrap().trim().into()
}

fn package(root: &Path) {
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 1 }\n").unwrap();
}

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    package(dir.path());
    git(dir.path(), &["init", "--quiet"]);
    dir
}

fn run(root: &Path, args: &[&str], code: i32) -> Output {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(root)
        .args(["verificable", "init", "--automation"])
        .args(args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
    output
}

fn json(root: &Path, args: &[&str], code: i32) -> Value {
    let output = run(root, args, code);
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["exit_code"], code);
    assert_eq!(report["path"], WORKFLOW);
    assert_eq!(report["verified"], false);
    assert_eq!(report["advisory"], true);
    assert_eq!(report["changed"], report["status"] == "installed");
    if code != 0 {
        assert!(report["workflow"].is_null());
        assert!(report["error"].is_string());
    }
    report
}

#[test]
fn preview_and_write_agree_without_changing_registrations() {
    let dir = project();
    let root = dir.path();
    fs::create_dir(root.join("tests")).unwrap();
    let registered = root.join("tests/verificable.rs");
    fs::write(&registered, "// keep my registration").unwrap();
    let preview = run(root, &[], 0).stdout;
    let plan = json(root, &["--json"], 0);
    assert_eq!(plan["status"], "preview");
    assert_eq!(plan["workflow"].as_str().unwrap().as_bytes(), preview);
    assert!(!root.join(".github").exists());
    let install = json(root, &["--write", "--json"], 0);
    assert_eq!(install["status"], "installed");
    assert_eq!(fs::read(root.join(WORKFLOW)).unwrap(), preview);
    assert_eq!(json(root, &["--json", "--write"], 0)["status"], "unchanged");
    assert_eq!(json(root, &["--json"], 0)["status"], "unchanged");
    assert_eq!(fs::read(root.join(WORKFLOW)).unwrap(), preview);
    assert_eq!(
        fs::read_dir(root.join(".github/workflows"))
            .unwrap()
            .count(),
        1
    );
    assert_eq!(
        fs::read_to_string(registered).unwrap(),
        "// keep my registration"
    );
    assert_eq!(
        fs::read_to_string(root.join("Cargo.toml")).unwrap(),
        MANIFEST
    );
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn only_the_fixed_destination_and_explicit_write_are_supported() {
    let dir = project();
    let root = dir.path();
    for args in [
        &["--json", "--write", "--write"][..],
        &["--json", "--json", "--write"],
        &["--write", "--json", "../other.yml"],
        &["--test", "--json"],
        &["--function", "value", "--json"],
        &["--automation", "--write", "--json"],
        &["--force", "--json", "--write"],
        &["--json", "--", "elsewhere"],
    ] {
        assert_eq!(json(root, args, 2)["status"], "input_error");
    }
    assert!(!root.join(".github").exists());
    let help = run(root, &["--help"], 0);
    assert!(String::from_utf8(help.stdout).unwrap().contains(WORKFLOW));
}

#[test]
fn failed_cargo_discovery_cannot_start_an_install() {
    let dir = project();
    let root = dir.path();
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(root)
        .env("CARGO", root.join("missing-cargo"))
        .args(["init", "--automation", "--write", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["status"], "tool_error");
    assert_eq!(report["changed"], false);
    assert!(!root.join(".github").exists());
}

#[test]
fn require_both_git_and_cargo_roots_and_support_virtual_workspaces() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let member = root.join("member");
    package(&member);
    json(&member, &["--write", "--json"], 2);
    git(root, &["init", "--quiet"]);
    json(root, &["--write", "--json"], 2);
    fs::write(root.join("Cargo.toml"), "[broken").unwrap();
    json(root, &["--write", "--json"], 2);
    fs::write(root.join("Cargo.toml"), "[workspace]\nmembers=['member']\n").unwrap();
    json(&member, &["--write", "--json"], 2);
    git(&member, &["init", "--quiet"]);
    json(&member, &["--write", "--json"], 2);
    assert!(!member.join(".github").exists());
    assert!(!root.join(".github").exists());
    run(root, &["--write"], 0);
    assert!(root.join(WORKFLOW).is_file());
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn refuse_conflicts_without_touching_any_workflow() {
    for name in [
        ".github",
        ".github/workflows",
        WORKFLOW,
        ".github/workflows/verificable-checks.yaml",
    ] {
        let dir = project();
        let root = dir.path();
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, b"custom\xff").unwrap();
        json(root, &["--json"], 2);
        json(root, &["--write", "--json"], 2);
        assert_eq!(fs::read(&path).unwrap(), b"custom\xff");
        if name != WORKFLOW {
            assert!(!root.join(WORKFLOW).exists());
        }
    }
    let dir = project();
    let root = dir.path();
    fs::create_dir_all(root.join(".github/workflows")).unwrap();
    let other = root.join(".github/workflows/custom.yml");
    fs::write(&other, "keep").unwrap();
    run(root, &["--write"], 0);
    let mut edited = fs::read(root.join(WORKFLOW)).unwrap();
    edited[0] = b'!';
    fs::write(root.join(WORKFLOW), &edited).unwrap();
    json(root, &["--write", "--json"], 2);
    assert_eq!(fs::read(root.join(WORKFLOW)).unwrap(), edited);
    assert_eq!(fs::read_to_string(other).unwrap(), "keep");
}

#[test]
fn do_not_install_under_an_alias_or_in_place_of_a_directory() {
    for name in [
        ".GitHub",
        ".github/Workflows",
        ".github/workflows/Verificable-Checks.yml",
        WORKFLOW,
    ] {
        let dir = project();
        let root = dir.path();
        let path = root.join(name);
        fs::create_dir_all(&path).unwrap();
        json(root, &["--write", "--json"], 2);
        assert_eq!(fs::read_dir(path).unwrap().count(), 0);
        assert!(!root.join(WORKFLOW).is_file());
    }
}

#[cfg(unix)]
#[test]
fn refuse_links_including_dangling_or_identical_files() {
    use std::os::unix::fs::symlink;
    for name in [
        ".github",
        ".github/workflows",
        WORKFLOW,
        "Cargo.toml",
        ".git",
    ] {
        let dir = project();
        let root = dir.path();
        let other = tempfile::tempdir().unwrap();
        let path = root.join(name);
        let target = other.path().join("target");
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        if path.exists() {
            fs::rename(&path, &target).unwrap();
        } else if name == WORKFLOW {
            fs::write(&target, run(root, &[], 0).stdout).unwrap();
        } else {
            fs::create_dir(&target).unwrap();
        }
        symlink(&target, &path).unwrap();
        json(root, &["--json"], 2);
        json(root, &["--json", "--write"], 2);
        assert_eq!(fs::read_link(&path).unwrap(), target);
        if matches!(name, ".github" | ".github/workflows") {
            assert_eq!(fs::read_dir(&target).unwrap().count(), 0);
        }
        fs::rename(&target, other.path().join("moved")).unwrap();
        json(root, &["--json", "--write"], 2);
        assert!(!target.exists());
        assert!(path.is_symlink());
    }
}

#[test]
fn pull_request_jobs_are_separate_advisory_and_pinned() {
    let dir = project();
    let workflow = String::from_utf8(run(dir.path(), &[], 0).stdout).unwrap();
    for marker in [
        "on:\n  pull_request:\n\npermissions:\n  contents: read\n",
        "runs-on: ubuntu-latest",
        "continue-on-error: true",
        "timeout-minutes: 40",
        "fail-fast: false",
        "check: [mutate, fault]",
        "ref: ${{ github.event.pull_request.head.sha }}",
        "persist-credentials: false",
        "fetch-depth: 0",
        "BASE_SHA: ${{ github.event.pull_request.base.sha }}",
        "HEAD_SHA: ${{ github.event.pull_request.head.sha }}",
        "cargo install --locked --debug --version '=27.1.0' cargo-mutants",
        concat!(
            "cargo install --locked --debug --version '=",
            env!("CARGO_PKG_VERSION"),
            "' verificable"
        ),
    ] {
        assert!(workflow.contains(marker), "{marker}");
    }
    let actions: Vec<_> = workflow
        .lines()
        .filter_map(|s| s.trim().strip_prefix("- uses: "))
        .collect();
    assert_eq!(actions.len(), 1);
    let pin = actions[0].strip_prefix("actions/checkout@").unwrap();
    assert!(pin.len() == 40 && pin.bytes().all(|b| b.is_ascii_hexdigit()));
    for forbidden in [
        "pull_request_target",
        "secrets.",
        "github.token",
        ": write",
        "--lib",
        "cargo test",
        "cargo verificable test",
        "actions/cache",
        "upload-artifact",
    ] {
        assert!(!workflow.contains(forbidden), "{forbidden}");
    }
}

// Run the actual Bash and Python from the YAML. Only the toolchain installer,
// wall-clock wrapper and Cargo are stand-ins. Git computes a real PR diff.
#[cfg(unix)]
mod script {
    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    struct Job {
        repo: TempDir,
        runner: TempDir,
        script: String,
        base: String,
        head: String,
    }

    fn commit(path: &Path) -> String {
        git(path, &["add", "."]);
        git(path, &["commit", "--quiet", "-m", "Sample"]);
        git(path, &["rev-parse", "HEAD"])
    }

    fn tool(bin: &Path, name: &str, body: &str) {
        let path = bin.join(name);
        fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    impl Job {
        fn new() -> Self {
            let repo = project();
            let root = repo.path();
            let base = commit(root);
            fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 2 }\n").unwrap();
            fs::create_dir_all(root.join("member/src/bin")).unwrap();
            fs::write(root.join("member/src/bin/private.rs"), "fn main() {}\n").unwrap();
            fs::create_dir(root.join("tests")).unwrap();
            fs::write(root.join("tests/other.rs"), "fn other() {}\n").unwrap();
            let head = commit(root);

            let yaml = String::from_utf8(run(root, &[], 0).stdout).unwrap();
            let script = yaml
                .split_once("        run: |\n")
                .unwrap()
                .1
                .lines()
                .map(|line| line.strip_prefix("          ").unwrap_or(line))
                .collect::<Vec<_>>()
                .join("\n");
            let runner = tempfile::tempdir().unwrap();
            let bin = runner.path().join("bin");
            fs::create_dir(&bin).unwrap();
            tool(
                &bin,
                "rustup",
                r#"
                if [ "$1" = run ]; then dirname "$(dirname "$0")"; fi"#,
            );
            tool(
                &bin,
                "timeout",
                r#"
                test "$1 $2 $3" = "-k 10s 1200s"
                shift 3
                exec "$@""#,
            );
            tool(
                &bin,
                "cargo",
                r#"
                test -z "${GITHUB_TOKEN-}${GITHUB_ENV-}${GITHUB_STEP_SUMMARY-}${RUNNER_TEMP-}"
                test "$CARGO_HOME" = "$(dirname "$HOME")/cargo"
                test "$RUSTUP_HOME" = "$(dirname "$HOME")/rustup"
                echo "$*" >> "$0.calls"
                echo private >&2
                case "$1" in
                  install) test -d ./home ;;
                  fetch) test -f Cargo.toml && test "$2" = --locked ;;
                  verificable)
                    test "$CARGO_NET_OFFLINE" = true
                    test "$4" = --in-diff
                    test "$6 $7 $8 $9 ${10}" = "--limit 5 --timeout 180 --json"
                    cp "$5" "$0.patch"
                    cat "$0.report"
                    exit "$(cat "$0.code")" ;;
                  *) exit 1 ;;
                esac"#,
            );
            Self {
                repo,
                runner,
                script,
                base,
                head,
            }
        }

        fn sample(
            &self,
            check: &str,
            code: i32,
            raw: &str,
            success: bool,
            message: &str,
        ) -> String {
            let runner = self.runner.path();
            fs::write(runner.join("bin/cargo.report"), raw).unwrap();
            fs::write(runner.join("bin/cargo.code"), code.to_string()).unwrap();
            fs::write(runner.join("bin/cargo.calls"), "").unwrap();
            let summary = runner.join("summary");
            fs::write(&summary, "").unwrap();
            let output = Command::new("bash")
                .args(["-eo", "pipefail", "-c", &self.script])
                .current_dir(self.repo.path())
                .env_clear()
                .env("HOME", runner)
                .env("PATH", format!("{}/bin:/usr/bin:/bin", runner.display()))
                .env("RUNNER_TEMP", runner)
                .env("CHECK", check)
                .env("BASE_SHA", &self.base)
                .env("HEAD_SHA", &self.head)
                .env("GITHUB_TOKEN", "private")
                .env("GITHUB_ENV", "private")
                .env("GITHUB_STEP_SUMMARY", &summary)
                .output()
                .unwrap();
            let summary = fs::read_to_string(summary).unwrap();
            let calls = fs::read_to_string(runner.join("bin/cargo.calls")).unwrap();
            assert!(
                output.stdout.is_empty() && output.stderr.is_empty(),
                "{output:?}"
            );
            assert_eq!(
                output.status.success(),
                success,
                "{output:?} {summary} {calls}"
            );
            assert!(summary.contains(message), "{summary} {calls}");
            assert!(!summary.contains("private"), "{summary}");
            summary
        }
    }

    fn fault(status: &str, code: i32, counts: [usize; 8]) -> Value {
        let [
            discovered,
            selected,
            attempted,
            injected,
            passed,
            failed,
            not_reached,
            incomplete,
        ] = counts;
        json!({
            "status":status, "exit_code":code, "replay":"private",
            "summary":{"discovered":discovered, "selected":selected, "attempted":attempted,
                "injected":injected, "passed":passed, "failed":failed,
                "not_reached":not_reached, "incomplete":incomplete}
        })
    }

    fn mutation(status: &str, code: i32, outcomes: &[&str]) -> Value {
        let n = outcomes.len();
        let count = |key: &str| outcomes.iter().filter(|o| **o == key).count();
        let viable = count("caught") + count("missed");
        let rows: Vec<_> = outcomes
            .iter()
            .enumerate()
            .map(|(i, outcome)| {
                let mut row = json!({
                    "id": format!("{i:064x}"), "status":outcome, "name":"private",
                    "tests":usize::from(matches!(*outcome, "caught" | "missed")),
                    "failed_tests":if *outcome == "caught" { vec!["private"] } else { vec![] }
                });
                if *outcome == "missed" {
                    row["suggestion"] = json!({"status":"confirmed","source":"private"});
                }
                row
            })
            .collect();
        let mut data = json!({
            "command":"mutate", "schema":"verificable.mutate.v1", "version":env!("CARGO_PKG_VERSION"),
            "backend":"cargo-mutants 27.1.0", "status":status, "exit_code":code,
            "verified":false, "file_verified":false, "comparison":null, "error":null,
            "scope":{"package":null,"test":null,"lib":false,"workspace":false},
            "selection":{"file":null,"id":null,"diff":true,"limit":5},
            "summary":{"discovered":n, "selected":n, "attempted":n-count("not_run"),
                "skipped":0, "outside_selection":0, "score":(viable > 0).then(|| count("caught") as f64 / viable as f64)},
            "skipped":[], "mutants":rows, "baseline":{"status":"passed","tests":1,"failed_tests":[]}
        });
        for key in [
            "caught", "missed", "unviable", "unstable", "not_run", "error", "timeout",
        ] {
            data["summary"][key] = json!(count(key));
        }
        data
    }

    #[test]
    fn changed_sources_only_and_no_checkout_scripts_or_previous_results() {
        let mut job = Job::new();
        let runner = job.runner.path();
        let result = mutation("caught", 0, &["caught"]);
        job.sample(
            "mutate",
            0,
            &result.to_string(),
            true,
            "All selected mutations were caught",
        );
        let patch = fs::read_to_string(runner.join("bin/cargo.patch")).unwrap();
        assert!(patch.contains("+++ b/src/lib.rs") && patch.contains("@@ -1 +1 @@"));
        assert!(patch.contains("+++ b/member/src/bin/private.rs"));
        assert!(!patch.contains("tests/other.rs"));
        let calls = fs::read_to_string(runner.join("bin/cargo.calls")).unwrap();
        assert!(calls.contains("fetch --locked\nverificable mutate --suggest --in-diff"));
        assert!(calls.contains("cargo-mutants"));
        job.sample("mutate", 0, "", false, "No reliable result");
        let good_head = job.head.clone();
        job.head = job.base.clone();
        job.sample("mutate", 0, &result.to_string(), false, "Setup failed");
        job.head = good_head;
        job.base = "--help".into();
        job.sample("mutate", 0, &result.to_string(), false, "Setup failed");
        job.base = job.head.clone();
        fs::write(job.repo.path().join("tests/other.rs"), "fn edited() {}\n").unwrap();
        job.head = commit(job.repo.path());
        job.sample(
            "mutate",
            0,
            &result.to_string(),
            true,
            "Zero attempts. No result",
        );
        tool(&runner.join("bin"), "grep", "exit 2");
        job.sample("mutate", 0, &result.to_string(), false, "Setup failed");
        assert!(fs::read(runner.join("bin/cargo.calls")).unwrap().is_empty());
    }

    #[test]
    fn surviving_mutations_preserve_suggestion_counts_and_incomplete_outcomes() {
        let job = Job::new();
        let mut report = mutation(
            "missed",
            7,
            &["missed", "missed", "missed", "caught", "unviable"],
        );
        report["mutants"][1]["suggestion"]["status"] = json!("unavailable");
        report["mutants"][2]["suggestion"]["status"] = json!("incomplete");
        let summary = job.sample(
            "mutate",
            7,
            &report.to_string(),
            false,
            "Surviving mutation observed. Partial sample",
        );
        for count in [
            "missed: 3",
            "suggestions confirmed: 1",
            "suggestions unavailable: 1",
            "suggestions incomplete: 1",
        ] {
            assert!(summary.contains(count), "{summary}");
        }
        report["mutants"][0]["suggestion"]["status"] = json!("private");
        job.sample("mutate", 7, &report.to_string(), false, "inconsistent");
        for (status, rows, expected) in [
            ("empty", vec![], "Zero mutations"),
            ("baseline_failed", vec!["not_run"], "No mutations attempted"),
            (
                "incomplete",
                vec!["caught", "unstable"],
                "Incomplete mutation sample",
            ),
        ] {
            let mut report = mutation(status, 8, &rows);
            if rows.is_empty() {
                report["baseline"] = Value::Null;
            } else if status == "baseline_failed" {
                report["baseline"]["status"] = json!("failed");
                report["baseline"]["failed_tests"] = json!(["private"]);
            }
            job.sample("mutate", 8, &report.to_string(), false, expected);
        }
    }

    #[test]
    fn a_fault_point_can_have_several_attempts_but_no_preview_or_partial_pass() {
        let job = Job::new();
        for (status, code, counts, message) in [
            (
                "tested",
                6,
                [1, 1, 2, 2, 2, 0, 0, 0],
                "All selected fault checks passed",
            ),
            (
                "failed",
                7,
                [2, 2, 2, 2, 1, 1, 0, 0],
                "Fault failure observed",
            ),
            ("failed", 7, [2, 2, 2, 1, 0, 1, 1, 1], "Partial sample"),
            (
                "incomplete",
                8,
                [2, 2, 1, 0, 0, 0, 1, 2],
                "Incomplete fault sample",
            ),
            (
                "incomplete",
                8,
                [1, 1, 0, 0, 0, 0, 0, 1],
                "No fault checks attempted",
            ),
            ("incomplete", 8, [0; 8], "Zero fault points"),
            ("preview", 0, [1, 1, 0, 0, 0, 0, 0, 0], "Preview only"),
            ("error", 3, [2, 2, 1, 1, 1, 0, 0, 1], "Tool error"),
            ("timeout", 124, [2, 2, 1, 1, 1, 0, 0, 1], "Timed out"),
        ] {
            let data = fault(status, code, counts);
            job.sample("fault", code, &data.to_string(), code == 6, message);
        }
        let calls = fs::read_to_string(job.runner.path().join("bin/cargo.calls")).unwrap();
        assert!(calls.contains("fetch --locked\nverificable fault --run --in-diff"));
        assert!(!calls.contains("cargo-mutants"));
        job.sample("fault", 2, "private", false, "Input rejected");
        job.sample("fault", 124, "", false, "Timed out");
    }

    #[test]
    fn contradictions_never_produce_a_positive_summary() {
        let job = Job::new();
        let valid = mutation("caught", 0, &["caught"]);
        for (key, wrong) in [
            ("/mutants/0/failed_tests", json!([])),
            ("/mutants/0/status", json!("missed")),
            ("/baseline/tests", json!(0)),
            ("/baseline/status", json!("unstable")),
            ("/exit_code", json!(7)),
            ("/exit_code", json!(false)),
            ("/summary/attempted", json!(0)),
            ("/summary/caught", json!(true)),
            ("/summary/score", json!(0.0)),
            ("/scope/lib", json!(true)),
            ("/selection/diff", json!(false)),
            ("/command", json!("private")),
        ] {
            let mut bad = valid.clone();
            *bad.pointer_mut(key).unwrap() = wrong;
            job.sample("mutate", 0, &bad.to_string(), false, "inconsistent");
        }
        for counts in [
            [0; 8],
            [1, 1, 0, 0, 0, 0, 0, 0],
            [1, 1, 1, 1, 0, 1, 0, 0],
            [1, 1, 1, 1, 1, 0, 1, 0],
            [1, 1, 1, 1, 1, 0, 0, 1],
            [1, 1, 1, 1, 0, 0, 0, 0],
            [1, 1, 2, 1, 1, 0, 0, 0],
            [2, 2, 1, 1, 1, 0, 0, 0],
            [1, 2, 2, 2, 2, 0, 0, 0],
            [1, 1, 6, 6, 6, 0, 0, 0],
        ] {
            let data = fault("tested", 6, counts);
            job.sample("fault", 6, &data.to_string(), false, "inconsistent");
        }
        let good = fault("tested", 6, [1, 1, 1, 1, 1, 0, 0, 0]).to_string();
        let duplicate = good.replacen('{', r#"{"status":"private","#, 1);
        job.sample("fault", 6, &duplicate, false, "inconsistent");
        job.sample("fault", 7, &good, false, "inconsistent");
    }
}
