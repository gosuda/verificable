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
fn check_is_opt_in_and_never_replaces_an_existing_workflow() {
    let dir = project();
    let root = dir.path();
    let preview = run(root, &["--check"], 0).stdout;
    let plan = json(root, &["--json", "--check"], 0);
    assert_eq!(plan["status"], "preview");
    assert_eq!(plan["workflow"].as_str().unwrap().as_bytes(), preview);
    assert!(!root.join(".github").exists());
    let install = json(root, &["--check", "--write", "--json"], 0);
    assert_eq!(install["status"], "installed");
    assert_eq!(install["workflow"], plan["workflow"]);
    assert_eq!(
        json(root, &["--write", "--json", "--check"], 0)["status"],
        "unchanged"
    );
    json(root, &["--write", "--json"], 2);
    assert_eq!(fs::read(root.join(WORKFLOW)).unwrap(), preview);
    fs::write(root.join(WORKFLOW), "# user edit\n").unwrap();
    json(root, &["--check", "--write", "--json"], 2);
    assert_eq!(fs::read(root.join(WORKFLOW)).unwrap(), b"# user edit\n");

    let other = project();
    let root = other.path();
    run(root, &["--write"], 0);
    let original = fs::read(root.join(WORKFLOW)).unwrap();
    assert_ne!(original, preview);
    json(root, &["--check", "--json"], 2);
    json(root, &["--check", "--write", "--json"], 2);
    assert_eq!(fs::read(root.join(WORKFLOW)).unwrap(), original);
}

#[test]
fn only_the_fixed_destination_and_explicit_write_are_supported() {
    let dir = project();
    let root = dir.path();
    for args in [
        &["--json", "--write", "--write"][..],
        &["--json", "--json", "--write"],
        &["--check", "--json", "--write", "--check"],
        &["--check", "--json", "--timeout", "9"],
        &["--check", "--json", "--limit", "1"],
        &["--check", "--write", "--json", "--force"],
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
    let help = String::from_utf8(run(root, &["--help"], 0).stdout).unwrap();
    for marker in [
        WORKFLOW,
        "--check",
        "--incremental",
        "same-repository PRs",
        "Forks run",
    ] {
        assert!(help.contains(marker), "{marker}");
    }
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

fn block(yaml: &str, key: &str, indent: &str) -> String {
    yaml.split_once(key)
        .unwrap()
        .1
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with(indent))
        .map(|line| line.strip_prefix(indent).unwrap_or(line))
        .collect::<Vec<_>>()
        .join("\n")
}

fn assert_advisory(workflow: &str) {
    let script = block(workflow, "        run: |\n", "          ");
    assert!(script.len() < 21_000);
    // The report contains the CLI's diagnostic for a failed Cargo baseline.
    // Only check itself should invoke the baseline.
    assert!(!script.contains("cargo test"));
    let reporter = block(workflow, "          REPORTER: |\n", "            ");
    assert!(!reporter.contains("${{"));
    for marker in [
        "on:\n  pull_request:\n\npermissions:\n  contents: read\n",
        "runs-on: ubuntu-latest",
        "continue-on-error: true",
        "timeout-minutes: 40",
        "fail-fast: false",
        "python3 -I -c \"$REPORTER\"",
        "limit = 32 * 1024 * 1024",
        "cache_limit = 256",
        "ref: ${{ github.event.pull_request.head.sha }}",
        "persist-credentials: false",
        "fetch-depth: 0",
        "BASE_SHA: ${{ github.event.pull_request.base.sha }}",
        "HEAD_SHA: ${{ github.event.pull_request.head.sha }}",
        "CACHE_ALLOWED: ${{ steps.restore.outcome == 'success' }}",
        "RESTORED: ${{ steps.restore.outputs.cache-matched-key != '' }}",
        "success() && steps.sample.outputs.save == 'true'",
        "steps.restore.outcome == 'success' && steps.restore.outputs.cache-primary-key != ''",
        "key: ${{ steps.restore.outputs.cache-primary-key }}",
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
        .filter_map(|s| s.trim().trim_start_matches("- ").strip_prefix("uses: "))
        .collect();
    assert_eq!(
        actions,
        [
            "actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803",
            "actions/cache/restore@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
            "actions/cache/save@55cc8345863c7cc4c66a329aec7e433d2d1c52a9",
        ]
    );
    for marker in [
        "github.event_name == 'pull_request' &&",
        "github.event.pull_request.head.repo.full_name == github.repository &&",
        "!github.event.pull_request.head.repo.fork &&",
        "github.ref == format('refs/pull/{0}/merge', github.event.pull_request.number)",
        "path: ${{ runner.temp }}/verificable-incremental-${{ matrix.check }}\n",
    ] {
        assert_eq!(workflow.matches(marker).count(), 2, "{marker}");
    }
    let prefix = concat!(
        "verificable-init-v1-pr-${{ github.event.pull_request.number }}-",
        "${{ github.event.pull_request.base.sha }}-${{ runner.os }}-${{ runner.arch }}-",
        env!("CARGO_PKG_VERSION"),
        "-${{ github.job }}-${{ matrix.check }}-"
    );
    assert_eq!(workflow.matches("restore-keys:").count(), 1);
    assert!(workflow.contains(&format!("restore-keys: {prefix}\n")));
    let suffix = "${{ github.run_id }}-${{ github.run_attempt }}";
    assert!(workflow.contains(&format!("key: {prefix}{suffix}\n")));
    for forbidden in [
        "pull_request_target",
        "secrets.",
        "github.token",
        ": write",
        "--lib",
        "cargo verificable test",
        "actions/cache@",
        "upload-artifact",
        "cargo install cargo-hax",
        "@VERSION@",
        "@SAMPLE@",
        "@REPORTER@",
    ] {
        assert!(!workflow.contains(forbidden), "{forbidden}");
    }
}

#[test]
fn pull_request_jobs_are_separate_advisory_and_pinned() {
    let dir = project();
    let default = String::from_utf8(run(dir.path(), &[], 0).stdout).unwrap();
    let combined = String::from_utf8(run(dir.path(), &["--check"], 0).stdout).unwrap();
    assert_advisory(&default);
    assert_advisory(&combined);
    assert!(default.contains("check: [mutate, fault]"));
    assert!(!default.contains("cargo verificable check "));
    assert!(combined.contains("check: [check]"));
    assert!(!combined.contains("cargo verificable mutate "));
    assert!(!combined.contains("cargo verificable fault "));
    assert_eq!(combined.matches("cargo install ").count(), 2);
    let command =
        "cargo verificable check --in-diff \"$patch\" --limit 5 --timeout 900 --incremental --json";
    assert_eq!(combined.matches(command).count(), 1);
}

// Run the actual Bash and Python from the YAML. Only the toolchain installer,
// wall-clock wrapper and Cargo are stand-ins. Git computes a real PR diff.
#[cfg(unix)]
#[path = "automation"]
mod script {
    mod check;

    use super::*;
    use serde_json::json;
    use std::os::unix::fs::PermissionsExt;

    struct Job {
        repo: TempDir,
        runner: TempDir,
        script: String,
        reporter: String,
        base: String,
        head: String,
        cache_allowed: bool,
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
            Self::with_args(&[])
        }

        fn with_args(args: &[&str]) -> Self {
            let repo = project();
            let root = repo.path();
            let base = commit(root);
            fs::write(root.join("src/lib.rs"), "pub fn value() -> u8 { 2 }\n").unwrap();
            fs::create_dir_all(root.join("member/src/bin")).unwrap();
            fs::write(root.join("member/src/bin/private.rs"), "fn main() {}\n").unwrap();
            fs::create_dir(root.join("tests")).unwrap();
            fs::write(root.join("tests/other.rs"), "fn other() {}\n").unwrap();
            let head = commit(root);

            let yaml = String::from_utf8(run(root, args, 0).stdout).unwrap();
            let script = block(&yaml, "        run: |\n", "          ");
            let reporter = block(&yaml, "          REPORTER: |\n", "            ");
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
                test -z "${GITHUB_TOKEN-}${GITHUB_ENV-}${GITHUB_STEP_SUMMARY-}${GITHUB_OUTPUT-}${RUNNER_TEMP-}"
                test -z "${ACTIONS_RUNTIME_TOKEN-}${CACHE_ALLOWED-}${RESTORED-}${REPORTER-}"
                test "$CARGO_HOME" = "$(dirname "$HOME")/cargo"
                test "$RUSTUP_HOME" = "$(dirname "$HOME")/rustup"
                echo "$*" >> "$0.calls"
                echo private >&2
                case "$1" in
                  install)
                    test -d ./home
                    if [ "$6" = cargo-mutants ] && [ -e "$0.no-mutants" ]; then exit 1; fi
                    test "$CARGO_TARGET_DIR" = "$(dirname "$HOME")/build"
                    test -z "${VERIFICABLE_INCREMENTAL_DIR-}" ;;
                  fetch)
                    test -f Cargo.toml
                    test "$2" = --locked
                    test -z "${VERIFICABLE_INCREMENTAL_DIR-}" ;;
                  verificable)
                    work="$(dirname "$(dirname "$0")")/verificable-sample-$2"
                    test "$CARGO_HOME" = "$work/cargo"
                    test "$VERIFICABLE_INCREMENTAL_DIR" = "$work/incremental"
                    test -d "$VERIFICABLE_INCREMENTAL_DIR"
                    test "$CARGO_NET_OFFLINE" = true
                    if [ "$2" = check ]; then
                      test "$#" = 10
                      test "$3" = "--in-diff"
                      test "$5 $6 $7 $8 $9 ${10}" = "--limit 5 --timeout 900 --incremental --json"
                      cp "$4" "$0.patch"
                    else
                      test "$4 $5" = "--incremental --in-diff"
                      test "$7 $8 $9 ${10} ${11}" = "--limit 5 --timeout 180 --json"
                      cp "$6" "$0.patch"
                    fi
                    if [ -x "$0.entries" ]; then "$0.entries"; fi
                    cat "$0.report"
                    exit "$(cat "$0.code")" ;;
                  *) exit 1 ;;
                esac"#,
            );
            Self {
                repo,
                runner,
                script,
                reporter,
                base,
                head,
                cache_allowed: true,
            }
        }

        // Build the job's diff for local checks in a locked, dependency-free project.
        fn prepare_campaign(&mut self, source: &str) {
            let root = self.repo.path();
            fs::write(root.join("src/lib.rs"), source).unwrap();
            fs::write(
                root.join("Cargo.lock"),
                "version = 4\n\n[[package]]\nname='sample'\nversion='0.1.0'\n",
            )
            .unwrap();
            self.head = commit(root);
            let patch = self.runner.path().join("source.diff");
            let diff = git(
                root,
                &[
                    "diff",
                    "--unified=0",
                    &self.base,
                    &self.head,
                    "--",
                    ":(glob)**/src/**/*.rs",
                ],
            );
            fs::write(&patch, diff).unwrap();
        }

        fn campaign(&mut self, source: &str, code: i32) -> Value {
            self.prepare_campaign(source);
            self.fault_report(code, &self.runner.path().join("receipts"))
        }

        fn fault_report(&self, code: i32, cache: &Path) -> Value {
            let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
                .current_dir(self.repo.path())
                .env("VERIFICABLE_INCREMENTAL", "on")
                .env("VERIFICABLE_INCREMENTAL_DIR", cache)
                .args([
                    "verificable",
                    "fault",
                    if code == 0 { "--list" } else { "--run" },
                    "--incremental",
                    "--in-diff",
                ])
                .arg(self.runner.path().join("source.diff"))
                .args(["--limit", "5", "--timeout", "180", "--json"])
                .output()
                .unwrap();
            assert_eq!(output.status.code(), Some(code), "{output:?}");
            let report: Value = serde_json::from_slice(&output.stdout).unwrap();
            assert_eq!(report["exit_code"], code);
            report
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
            // A hosted job gets a fresh runner. Preserve just the simulated
            // actions/cache directory between attempts, not the install.
            let work = runner.join(format!("verificable-sample-{check}"));
            if work.exists() {
                fs::remove_dir_all(work).unwrap();
            }
            let cache = runner.join(format!("verificable-incremental-{check}"));
            let restored = self.cache_allowed && cache.symlink_metadata().is_ok();
            let outputs = runner.join("outputs");
            fs::write(&outputs, "").unwrap();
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
                .env("REPORTER", &self.reporter)
                .env("BASE_SHA", &self.base)
                .env("HEAD_SHA", &self.head)
                .env("CACHE_ALLOWED", self.cache_allowed.to_string())
                .env("RESTORED", restored.to_string())
                .env("GITHUB_TOKEN", "private")
                .env("ACTIONS_RUNTIME_TOKEN", "private")
                .env("GITHUB_ENV", "private")
                .env("GITHUB_OUTPUT", &outputs)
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
            if !success || !self.cache_allowed {
                assert!(fs::read(outputs).unwrap().is_empty());
            }
            summary
        }
    }

    fn incremental(check: &str, status: &str) -> Value {
        let mut info = json!({
            "schema":1, "mode":"reuse", "reused":0, "executed":0, "bypassed":0,
            "units":[{"method":check, "name":"private", "status":status}]
        });
        info[status] = json!(1);
        info
    }

    fn fault_summary(counts: [usize; 8]) -> Value {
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
        json!({"discovered":discovered, "held":0, "selected":selected, "attempted":attempted,
            "injected":injected, "passed":passed, "failed":failed,
            "not_reached":not_reached, "incomplete":incomplete})
    }

    fn mutation(status: &str, code: i32, outcomes: &[&str]) -> Value {
        let n = outcomes.len();
        let count = |key: &str| outcomes.iter().filter(|o| **o == key).count();
        let viable = count("caught") + count("missed");
        let rows: Vec<_> = outcomes
            .iter()
            .enumerate()
            .map(|(i, outcome)| {
                let suggestion = match *outcome {
                    "caught" | "missed" => "unavailable",
                    _ => "incomplete",
                };
                json!({
                    "id": format!("{i:064x}"), "status":outcome, "name":"private",
                    "package":"sample", "file":"src/private.rs", "function":"private",
                    "line":1, "column":1, "genre":"FnValue", "reason":"private",
                    "suggestion":{"status":suggestion,"reason":"private"},
                    "tests":usize::from(matches!(*outcome, "caught" | "missed")),
                    "failed_tests":if *outcome == "caught" { vec!["private"] } else { vec![] }
                })
            })
            .collect();
        let mut data = json!({
            "incremental":incremental("mutate", "executed"),
            "command":"mutate", "schema":"verificable.mutate.v1", "version":env!("CARGO_PKG_VERSION"),
            "backend":"cargo-mutants 27.1.0", "status":status, "exit_code":code,
            "verified":false, "file_verified":false, "comparison":null, "error":null,
            "scope":{"package":null,"test":null,"lib":false,"workspace":false},
            "selection":{"file":null,"id":null,"diff":true,"limit":5},
            "summary":{"discovered":n, "selected":n, "attempted":n-count("not_run"),
                "skipped":0, "outside_selection":0, "score":(viable > 0).then(|| count("caught") as f64 / viable as f64)},
            "skipped":[], "mutants":rows, "baseline":{"status":"passed","tests":1,"failed_tests":[],"reason":"private"}
        });
        for key in [
            "caught", "missed", "unviable", "unstable", "not_run", "error", "timeout",
        ] {
            data["summary"][key] = json!(count(key));
        }
        data
    }

    fn passing_fault() -> Value {
        let id = "a".repeat(64);
        json!({
            "incremental":incremental("fault", "executed"),
            "status":"tested", "exit_code":6, "summary":fault_summary([1,1,2,2,2,0,0,0]),
            "original_tests":1, "sites":[{"id":id,"file":"src/private.rs","function":"private",
                "line":1,"end_line":1,"reason":null,"write":false}],
            "observations":[{"id":id,"status":"observed","calls":1,"successful":1}],
            "attempts":[{"id":id,"nth":1,"action":"fail","status":"passed"},
                        {"id":id,"nth":1,"action":"lose-response","status":"passed"}]
        })
    }

    #[test]
    fn reuse_is_pr_and_method_local_and_never_replaces_report_validation() {
        let mut job = Job::new();
        let runner = job.runner.path();
        let bin = runner.join("bin");
        let cache = runner.join("verificable-incremental-mutate");
        let outputs = runner.join("outputs");
        let file = cache.join(format!("{:064x}.json", 42));
        tool(
            &bin,
            "cargo.entries",
            r#"
            entry="$VERIFICABLE_INCREMENTAL_DIR/$(printf '%064x' 42).json"
            if [ -f "$entry" ]; then
              test "$(cat "$entry")" = '{"schema":1}'
              touch "$0.restored"
            else
              echo '{"schema":1}' > "$entry"
            fi"#,
        );
        let mut report = mutation("caught", 0, &["caught"]);
        let sample = |job: &Job, data: &Value, pass, message: &str| {
            job.sample("mutate", 0, &data.to_string(), pass, message);
        };
        sample(&job, &report, true, "reused: 0");
        assert_eq!(fs::read_to_string(&outputs).unwrap(), "save=true\n");
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{\"schema\":1}\n");

        // A fork ignores even an existing cache directory and cannot claim a hit.
        job.cache_allowed = false;
        sample(&job, &report, true, "reused: 0");
        report["incremental"] = incremental("mutate", "reused");
        sample(&job, &report, false, "inconsistent");
        assert!(!bin.join("cargo.entries.restored").exists());
        job.cache_allowed = true;

        // Fault and mutation checks cannot share even identically named entries.
        let mut fault = passing_fault();
        job.sample("fault", 6, &fault.to_string(), true, "reused: 0");
        assert_eq!(fs::read_to_string(&outputs).unwrap(), "save=true\n");
        assert!(!bin.join("cargo.entries.restored").exists());
        fault["incremental"] = incremental("fault", "reused");
        job.sample("fault", 6, &fault.to_string(), true, "reused: 1");
        assert!(bin.join("cargo.entries.restored").exists());
        fs::remove_file(bin.join("cargo.entries.restored")).unwrap();
        sample(&job, &report, true, "reused: 1");
        assert!(bin.join("cargo.entries.restored").exists());
        assert!(fs::read(outputs).unwrap().is_empty());

        // Restoring a previous success cannot mask missing evidence or failures.
        fs::create_dir(&cache).unwrap();
        fs::write(file, "{\"schema\":1}").unwrap();
        report["mutants"][0]["failed_tests"] = json!([]);
        sample(&job, &report, false, "inconsistent");
        let missed = mutation("missed", 7, &["missed"]);
        job.sample("mutate", 7, &missed.to_string(), false, "Surviving");
    }

    fn seed_cache(cache: &Path, count: usize) {
        fs::create_dir(cache).unwrap();
        for n in 0..count {
            fs::write(cache.join(format!("{n:064x}.json")), r#"{"schema":1}"#).unwrap();
        }
    }

    #[test]
    fn reject_257_imported_or_new_records() {
        let job = Job::new();
        let runner = job.runner.path();
        let cache = runner.join("verificable-incremental-mutate");
        seed_cache(&cache, 257);
        tool(
            &runner.join("bin"),
            "cargo.entries",
            r#"
            dir="$VERIFICABLE_INCREMENTAL_DIR"
            test -z "$(ls -A "$dir")"
            cp "$dir"/../restored/*.json "$dir/""#,
        );
        let report = mutation("caught", 0, &["caught"]);
        job.sample("mutate", 0, &report.to_string(), true, "reused: 0");
        assert!(!cache.exists());
        assert!(fs::read(runner.join("outputs")).unwrap().is_empty());
    }

    #[test]
    fn retain_rewritten_records_and_check_every_file_before_eviction() {
        let job = Job::new();
        let runner = job.runner.path();
        let cache = runner.join("verificable-incremental-mutate");
        seed_cache(&cache, 256);
        let report = mutation("caught", 0, &["caught"]).to_string();
        let update = |old: usize, replacement: &str| {
            let new = old + 1;
            let body = format!(
                r#"cd "$VERIFICABLE_INCREMENTAL_DIR"
                echo '{replacement}' > {old:064x}.json
                echo '{{}}' > {new:064x}.json
                touch -t 200001010000 *.json"#
            );
            tool(&runner.join("bin"), "cargo.entries", &body);
            job.sample("mutate", 0, &report, true, "reused: 0");
        };
        update(255, "{}");
        for n in [255, 256] {
            let file = cache.join(format!("{n:064x}.json"));
            assert_eq!(fs::read(file).unwrap(), b"{}\n");
        }
        update(256, "invalid");
        assert!(!cache.exists());
        assert!(fs::read(runner.join("outputs")).unwrap().is_empty());
    }

    #[test]
    fn never_share_uncontrolled_cache_files_or_follow_links() {
        let job = Job::new();
        let runner = job.runner.path();
        let bin = runner.join("bin");
        let cache = runner.join("verificable-incremental-mutate");
        let report = mutation("caught", 0, &["caught"]).to_string();
        for extra in [
            r#"echo private > "$dir/output.log""#,
            r#"mkdir "$dir/nested""#,
            // Use a different key so the copy also works on case-insensitive filesystems.
            r#"cp "$entry" "$dir/$(printf '%064X' 43).json""#,
            r#"ln -s "$entry" "$dir/$(printf '%064x' 43).json""#,
            r#"ln "$entry" "$0.link""#,
            r#"mv "$dir" "$dir.moved"; ln -s "$dir.moved" "$dir""#,
            r#"echo private > "$entry""#,
            r#"cp "$(dirname "$0")/cargo.report" "$entry""#,
            r#"printf '%1048575s{}' ' ' > "$entry""#,
        ] {
            let body = format!(
                r#"
                dir="$VERIFICABLE_INCREMENTAL_DIR"
                test -z "$(ls -A "$dir")"
                entry="$dir/$(printf '%064x' 42).json"
                echo '{{"schema":1}}' > "$entry"
                {extra}"#
            );
            tool(&bin, "cargo.entries", &body);
            job.sample("mutate", 0, &report, true, "reused: 0");
            assert!(
                fs::read(runner.join("outputs")).unwrap().is_empty(),
                "{extra}"
            );
            assert!(!cache.exists());
        }
        // Exactly one MiB is eligible. Ignore it inside a linked or dirty restore.
        tool(
            &bin,
            "cargo.entries",
            r#"
            test -z "$(ls -A "$VERIFICABLE_INCREMENTAL_DIR")"
            printf '%1048574s{}' ' ' > "$VERIFICABLE_INCREMENTAL_DIR/$(printf '%064x' 42).json""#,
        );
        job.sample("mutate", 0, &report, true, "reused: 0");
        let outside = runner.join("outside");
        fs::rename(&cache, &outside).unwrap();
        std::os::unix::fs::symlink(&outside, &cache).unwrap();
        job.sample("mutate", 0, &report, true, "reused: 0");
        fs::write(cache.join("log"), "private").unwrap();
        job.sample("mutate", 0, &report, true, "reused: 0");
        assert!(outside.is_dir());
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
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
        assert!(
            calls.contains("fetch --locked\nverificable mutate --suggest --incremental --in-diff")
        );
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
        report["mutants"][0]["suggestion"] = json!({
            "status":"confirmed", "reason":"private", "test":"private", "code":"private",
            "input":{"x":"0"}, "property":"private", "command":"private", "seed":0,
            "basis":{"kind":"assertion","file":"src/private.rs","line":1,"column":1,"expression":"private"},
            "original_inputs":1, "original_passes":2, "mutant_failures":2, "limitations":"private"
        });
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
        for (field, bad) in [
            ("status", json!("private")),
            ("seed", json!(false)),
            ("original_inputs", json!(false)),
            ("original_passes", json!(1)),
            ("mutant_failures", json!(0)),
            ("code", Value::Null),
        ] {
            let mut invalid = report.clone();
            invalid["mutants"][0]["suggestion"][field] = bad;
            job.sample("mutate", 7, &invalid.to_string(), false, "inconsistent");
        }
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
        for (status, code, outcome, message) in [
            ("tool_error", 3, "error", "Tool error"),
            ("timeout", 124, "timeout", "Timed out"),
        ] {
            let report = mutation(status, code, &["caught", outcome]);
            let summary = job.sample("mutate", code, &report.to_string(), false, message);
            assert!(summary.contains("attempted: 2"), "{summary}");
            let bad = mutation(status, code, &["caught"]);
            job.sample("mutate", code, &bad.to_string(), false, "inconsistent");
        }
    }

    fn check_full_cache_rollover(job: &Job, passing: &Value) {
        let runner = job.runner.path();
        let cache = runner.join("verificable-incremental-fault");
        seed_cache(&cache, 256);
        // Add the eight actual CLI records to a full restore in the installed script.
        assert_eq!(fs::read_dir(runner.join("receipts")).unwrap().count(), 8);
        tool(
            &runner.join("bin"),
            "cargo.entries",
            r#"
            dir="$VERIFICABLE_INCREMENTAL_DIR"
            test "$(ls -A "$dir" | wc -l)" -eq 256
            cp "$(dirname "$0")"/../receipts/*.json "$dir/""#,
        );
        let summary = job.sample(
            "fault",
            6,
            &passing.to_string(),
            true,
            "All selected fault checks passed",
        );
        assert!(summary.contains("attempted: 5") && summary.contains("passed: 5"));
        assert_eq!(
            fs::read_to_string(runner.join("outputs")).unwrap(),
            "save=true\n"
        );
        assert_eq!(fs::read_dir(&cache).unwrap().count(), 256);
        fs::remove_file(runner.join("bin/cargo.entries")).unwrap();

        // Let the CLI check the saved evidence again, including every key and checksum.
        let warm = job.fault_report(6, &cache);
        assert_eq!(warm["incremental"]["reused"], 8);
        assert_eq!(warm["incremental"]["executed"], 0);
        job.sample("fault", 6, &warm.to_string(), true, "reused: 8");
    }

    #[test]
    fn long_call_sequences_leave_an_incomplete_sample_with_all_pending_plans() {
        let mut job = Job::new();
        let mut report = job.campaign(
            r#"pub fn write(buf: &[u8]) -> std::io::Result<usize> { Ok(buf.len()) }
#[test]
fn many() {
    for _ in 0..1050 {
        let _ = write(&[1, 2, 3]);
    }
}
"#,
            8,
        );
        assert_eq!(report["observations"][0]["calls"], 1050);
        assert_eq!(report["remaining"].as_array().unwrap().len(), 3 * 1050 - 5);
        job.sample(
            "fault",
            8,
            &report.to_string(),
            false,
            "Incomplete fault sample",
        );
        report["observations"][0]["calls"] = json!(16_385);
        job.sample("fault", 8, &report.to_string(), false, "inconsistent");
    }

    #[test]
    fn a_fault_point_can_have_several_attempts_but_no_preview_or_partial_pass() {
        let mut job = Job::new();
        let passing = job.campaign(
            r#"fn private() -> Result<(), String> { Ok(()) }
pub fn save(on: bool) -> Result<(), String> { if on { private() } else { Err("offline".into()) } }
pub fn write(buf: &[u8]) -> std::io::Result<usize> { Ok(buf.len()) }
#[test]
fn retry() {
    assert!(save(false).is_err());
    assert!(save(true).or_else(|_| save(true)).is_ok());
    let _ = write(&[1, 2, 3]);
}
"#,
            6,
        );
        assert_eq!(passing["summary"]["held"], 1);
        assert_eq!(passing["attempts"][0]["nth"], 2);
        assert_eq!(passing["attempts"][4]["prefix_bytes"], 1);
        check_full_cache_rollover(&job, &passing);
        for (key, wrong) in [
            ("/sites/0/reason", Value::Null),
            ("/sites/1/id", passing["sites"][0]["id"].clone()),
            ("/sites/1/write", json!(true)),
            ("/sites/2/write", json!(false)),
            ("/observations/0/id", passing["sites"][0]["id"].clone()),
            ("/observations/1/id", passing["sites"][1]["id"].clone()),
            ("/attempts/1/id", passing["sites"][0]["id"].clone()),
            ("/attempts/4/prefix_bytes", json!(0)),
            ("/attempts/4/action", json!("fail")),
            ("/summary/held", json!(0)),
            ("/summary/selected", json!(1)),
        ] {
            let mut bad = passing.clone();
            *bad.pointer_mut(key).unwrap() = wrong;
            job.sample("fault", 6, &bad.to_string(), false, "inconsistent");
        }
        // Five passes can still leave a successful call without either plan.
        let mut limited = passing.clone();
        limited["observations"][1]["calls"] = json!(2);
        limited["observations"][1]["successful"] = json!(2);
        job.sample("fault", 6, &limited.to_string(), false, "inconsistent");
        limited["status"] = json!("incomplete");
        limited["exit_code"] = json!(8);
        limited["summary"]["incomplete"] = json!(1);
        limited["notes"] = json!(["private"]);
        if limited["remaining"].is_array() {
            let id = &passing["observations"][1]["id"];
            limited["remaining"] = json!([
                {"id":id,"nth":2,"action":"fail"},
                {"id":id,"nth":2,"action":"lose-response"}
            ]);
            limited["summary"]["remaining"] = json!(2);
            if limited["summary"]["planned"].is_number() {
                limited["summary"]["planned"] = json!(7);
            }
        }
        job.sample(
            "fault",
            8,
            &limited.to_string(),
            false,
            "Incomplete fault sample",
        );

        let failure = job.campaign(
            r#"pub fn save() -> Result<(), String> { Ok(()) }
pub fn unused() -> Result<(), String> { Ok(()) }
#[test]
fn private() { save().unwrap(); }
"#,
            7,
        );
        assert_eq!(failure["summary"]["not_reached"], 1);
        job.sample(
            "fault",
            7,
            &failure.to_string(),
            false,
            "Fault failure observed. Partial sample",
        );
        let mut missing = failure.clone();
        missing["attempts"][0]["failed_tests"] = json!([]);
        job.sample("fault", 7, &missing.to_string(), false, "inconsistent");
        let mut complete = failure;
        complete["sites"].as_array_mut().unwrap().pop();
        complete["observations"].as_array_mut().unwrap().pop();
        for key in ["selected", "discovered", "found", "eligible"] {
            if complete["summary"][key].is_number() {
                complete["summary"][key] = json!(1);
            }
        }
        complete["summary"]["not_reached"] = json!(0);
        complete["summary"]["incomplete"] = json!(0);
        let summary = job.sample(
            "fault",
            7,
            &complete.to_string(),
            false,
            "Fault failure observed.",
        );
        assert!(!summary.contains("Partial sample"));
        let no_checks = job.campaign("pub fn unused() -> Result<(), String> { Ok(()) }\n", 8);
        job.sample(
            "fault",
            8,
            &no_checks.to_string(),
            false,
            "No fault checks attempted",
        );
        let empty = job.campaign("pub fn other() {}\n", 8);
        job.sample("fault", 8, &empty.to_string(), false, "Zero fault points");
        let preview = job.campaign("pub fn save() -> Result<(), String> { Ok(()) }\n", 0);
        job.sample("fault", 0, &preview.to_string(), false, "Preview only");

        for (status, code, message) in [
            ("incomplete", 8, "Incomplete fault sample"),
            ("error", 3, "Tool error"),
            ("timeout", 124, "Timed out"),
        ] {
            let mut data = passing.clone();
            data["status"] = json!(status);
            data["exit_code"] = json!(code);
            data["attempts"][4]["status"] = if code == 8 {
                json!("unconfirmed")
            } else {
                data["notes"] = json!(["private"]);
                json!("interrupted")
            };
            data["summary"]["incomplete"] = json!(1);
            data["summary"]["injected"] = json!(4);
            data["summary"]["passed"] = json!(4);
            if code != 8 && data["remaining"].is_array() {
                let mut pending = data["attempts"][4].clone();
                pending.as_object_mut().unwrap().remove("status");
                data["timed_out"] = json!(code == 124);
                data["remaining"] = json!([pending]);
                data["summary"]["remaining"] = json!(1);
                if data["summary"]["interrupted"].is_number() {
                    data["summary"]["interrupted"] = json!(1);
                }
            }
            let summary = job.sample("fault", code, &data.to_string(), false, message);
            assert!(summary.contains("incomplete: 1"), "{summary}");
        }
        let calls = fs::read_to_string(job.runner.path().join("bin/cargo.calls")).unwrap();
        assert!(calls.contains("fetch --locked\nverificable fault --run --incremental --in-diff"));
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
            ("/mutants/0/suggestion", Value::Null),
            ("/mutants/0/suggestion/status", json!("confirmed")),
            ("/mutants/0/line", json!(false)),
            ("/mutants/0/file", json!("")),
            ("/mutants/0/tests", json!(true)),
            ("/mutants/0/reason", Value::Null),
            ("/mutants/0/id", json!("private")),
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
            ("/incremental", Value::Null),
            ("/incremental/schema", json!(true)),
            ("/incremental/mode", json!("refresh")),
            ("/incremental/reused", json!(1)),
            ("/incremental/executed", json!(true)),
            ("/incremental/bypassed", json!(-1)),
            ("/incremental/units", json!([])),
            ("/incremental/units/0/method", json!("fault")),
            ("/incremental/units/0/name", json!("")),
            ("/incremental/units/0/status", json!("private")),
        ] {
            let mut bad = valid.clone();
            *bad.pointer_mut(key).unwrap() = wrong;
            job.sample("mutate", 0, &bad.to_string(), false, "inconsistent");
        }
        for field in ["pbt", "lean", "before"] {
            let mut bad = valid.clone();
            bad["mutants"][0][field] = json!({"status":"private"});
            job.sample("mutate", 0, &bad.to_string(), false, "inconsistent");
        }
    }

    #[test]
    fn fault_counts_cannot_stand_in_for_execution() {
        let job = Job::new();
        let mut report = json!({
            "status":"tested", "exit_code":6, "summary":fault_summary([1,1,1,1,1,0,0,0]),
            "original_tests":0, "sites":[], "observations":[], "attempts":[]
        });
        job.sample("fault", 6, &report.to_string(), false, "inconsistent");
        report["summary"].as_object_mut().unwrap().remove("held");
        job.sample("fault", 6, &report.to_string(), false, "inconsistent");

        let valid = passing_fault();
        job.sample(
            "fault",
            6,
            &valid.to_string(),
            true,
            "All selected fault checks passed",
        );
        for (key, wrong) in [
            ("/original_tests", json!(0)),
            ("/original_tests", json!(true)),
            ("/sites", json!([])),
            ("/sites/0/reason", json!("private")),
            ("/sites/0/id", json!("private")),
            ("/observations", json!([])),
            ("/observations/0/status", json!("not_reached")),
            ("/observations/0/calls", json!(0)),
            ("/observations/0/successful", json!(0)),
            ("/observations/0/successful", json!(true)),
            ("/attempts", json!([])),
            ("/attempts/0/nth", json!(true)),
            ("/attempts/1/nth", json!(2)),
            ("/attempts/0/status", json!("unconfirmed")),
            ("/attempts/1/status", json!("failed")),
            ("/attempts/1/action", json!("fail")),
            ("/attempts/0/id", json!("b".repeat(64))),
            ("/status", json!("failed")),
        ] {
            let mut bad = valid.clone();
            *bad.pointer_mut(key).unwrap() = wrong;
            job.sample("fault", 6, &bad.to_string(), false, "inconsistent");
        }
        let mut bad = valid.clone();
        bad["attempts"][0]["failed_tests"] = json!(["private"]);
        job.sample("fault", 6, &bad.to_string(), false, "inconsistent");
        bad = valid.clone();
        bad["attempts"].as_array_mut().unwrap().pop();
        bad["summary"] = fault_summary([1, 1, 1, 1, 1, 0, 0, 0]);
        job.sample("fault", 6, &bad.to_string(), false, "inconsistent");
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
            let mut bad = valid.clone();
            bad["summary"] = fault_summary(counts);
            job.sample("fault", 6, &bad.to_string(), false, "inconsistent");
        }
        let good = valid.to_string();
        let duplicate = good.replacen('{', r#"{"status":"private","#, 1);
        job.sample("fault", 6, &duplicate, false, "inconsistent");
        job.sample("fault", 7, &good, false, "inconsistent");
    }
}
