//! Failed builds must stay out of both mutation scores and fault evidence.
use serde_json::Value;
use std::{fs, process::Command};
use tempfile::TempDir;

const MANIFEST: &str = "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n[workspace]\n";
const SOURCE: &str = "pub fn cap(input: u8) -> u8 {
    input.min(1)
}
pub fn load() -> Result<u8, &'static str> { Ok(1) }
#[test] fn check() { assert_eq!(cap(2), 1); assert!(load().is_ok()); }
";

fn project() -> TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(root.join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version = 4\n[[package]]\nname = \"sample\"\nversion = \"0.1.0\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), SOURCE).unwrap();
    dir
}

fn cli(dir: &TempDir, command: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(dir.path().join("project"))
        .env("CARGO_HOME", dir.path().join("cargo-home"))
        .env("VERIFICABLE_INCREMENTAL", "off")
        .args(["verificable", command, "--lib"]);
    if command == "fault" {
        cmd.arg("--run");
    }
    cmd
}

#[test]
fn fault_passes_only_requested_test_inputs_and_keys_even_dynamic_lookups() {
    let dir = project();
    let test = r#"
#[test]
fn test_input() {
    for name in ["VERIFICABLE_TEST_ENV", "PRIVATE_CANARY", "CARGO_REGISTRY_TOKEN", "HTTPS_PROXY"] {
        assert!(std::env::var_os(name).is_none(), "{name}");
    }
    let key = ["SAMPLE", "INPUT"].join("_");
    let result = load();
    if std::env::var_os(key).is_some() {
        assert!(result.is_ok());
    }
}
"#;
    fs::write(
        dir.path().join("project/src/lib.rs"),
        format!("pub fn load() -> Result<u8, &'static str> {{ Ok(1) }}\n{test}"),
    )
    .unwrap();
    let run = |pass: &str, input: Option<&str>, code: i32| {
        let mut command = cli(&dir, "fault");
        command
            .env("VERIFICABLE_INCREMENTAL", "on")
            .env("VERIFICABLE_INCREMENTAL_DIR", dir.path().join("results"))
            .env("PRIVATE_CANARY", "synthetic")
            .env("HTTPS_PROXY", "http://127.0.0.1:1")
            .env("CARGO_REGISTRY_TOKEN", "synthetic")
            .env("RUSTFLAGS", "--invalid-ambient-flag")
            .env("RUSTC_WRAPPER", "rustc")
            .env("VERIFICABLE_TEST_ENV", pass)
            .env_remove("SAMPLE_INPUT");
        if let Some(value) = input {
            command.env("SAMPLE_INPUT", value);
        }
        let output = command
            .args(["--action", "fail", "--json"])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert!(!value.to_string().contains("synthetic"));
        value
    };
    assert_eq!(run("", Some("set"), 6)["summary"]["passed"], 1);
    assert_eq!(run("SAMPLE_INPUT", None, 6)["incremental"]["reused"], 0);
    assert_eq!(run("SAMPLE_INPUT", None, 6)["incremental"]["reused"], 3);
    assert_eq!(run("SAMPLE_INPUT", Some(""), 7)["summary"]["failed"], 1);
    assert_eq!(run("RUSTFLAGS", None, 3)["summary"]["injected"], 0);
}

#[test]
fn a_missing_metadata_command_cannot_publish_a_private_path() {
    let dir = project();
    let secret = "private-cargo-path";
    let output = cli(&dir, "fault")
        .env("CARGO", dir.path().join(secret))
        .args(["--workspace", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert!(!data.to_string().contains(secret), "{data}");
    assert_eq!(data["cause"], "unknown");
}

#[test]
fn check_validates_the_default_home_when_cargo_home_is_empty_or_absent() {
    let dir = project();
    let user = dir.path().join("PRIVATE-user");
    fs::create_dir_all(user.join(".cargo")).unwrap();
    fs::write(
        user.join(".cargo/config.toml"),
        "[profile.test.package.PRIVATE]\noverflow-checks=false",
    )
    .unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(dir.path().join("project"))
        .env("HOME", &user)
        .env("USERPROFILE", &user)
        .env_remove("CARGO_HOME")
        .env("CARGO", user.join("PRIVATE-missing"))
        .args(["check", "--json"]);
    for empty in [false, true] {
        if empty {
            cmd.env("CARGO_HOME", "");
        }
        let output = cmd.output().unwrap();
        assert_eq!(output.status.code(), Some(3), "{output:?}");
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let reason = report["cargo"]["reason"].as_str().unwrap();
        assert!(reason.contains("CARGO_HOME/config.toml"), "{report}");
        assert!(reason.contains("profile"), "{report}");
        assert!(!report.to_string().contains("PRIVATE"), "{report}");
    }
}

fn failure(cmd: &mut Command, cause: &str, detail: &str) -> Value {
    let text = cmd.output().unwrap();
    assert_eq!(text.status.code(), Some(3), "{text:?}");
    let out = String::from_utf8(text.stdout).unwrap();
    assert!(out.contains(detail), "{out}");
    assert!(!out.contains(['\r', '\x1b', '\u{202e}']), "{out:?}");
    assert!(out.len() < 4096, "unbounded diagnostic");

    let json = cmd.arg("--json").output().unwrap();
    assert_eq!(json.status.code(), Some(3), "{json:?}");
    for stream in [&json.stdout, &json.stderr] {
        let s = String::from_utf8_lossy(stream);
        for private in [detail, "PRIVATE", "verificable-mutate-", "target/debug"] {
            assert!(!s.contains(private), "{s:?}");
        }
    }
    let report: Value = serde_json::from_slice(&json.stdout).unwrap();
    assert_eq!(report["exit_code"], 3, "{report}");
    assert_eq!(report["cause"], cause, "{report}");
    if report["command"] == "mutate" {
        assert_eq!(report["status"], "tool_error");
        assert_eq!(report["summary"]["caught"], 0);
        assert_eq!(report["summary"]["missed"], 0);
        assert_eq!(report["summary"]["unviable"], 0);
        assert!(report["summary"]["score"].is_null());
    } else {
        assert_eq!(report["status"], "error");
        assert_eq!(report["summary"]["injected"], 0);
        assert_eq!(report["summary"]["failed"], 0);
    }
    report
}

#[test]
fn real_offline_and_locked_cargo_diagnostics_are_distinct() {
    let dir = project();
    let manifest = dir.path().join("project/Cargo.toml");
    fs::write(
        &manifest,
        format!("{MANIFEST}\n[dependencies]\nverificable-missing-fixture-41 = \"=1.0.0\"\n"),
    )
    .unwrap();
    failure(
        &mut cli(&dir, "fault"),
        "offline_dependency",
        "verificable-missing-fixture-41",
    );
    fs::write(manifest, MANIFEST.replace("0.1.0", "0.2.0")).unwrap();
    failure(&mut cli(&dir, "fault"), "lockfile", "--locked");
}

#[cfg(unix)]
mod unix {
    use super::*;
    use std::{
        env,
        os::unix::fs::PermissionsExt,
        path::{Path, PathBuf},
    };

    fn executable(path: &Path, script: &str) {
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
    }

    // The wrapper selects its own backend. The Cargo that compiled this test
    // can be a fork that names each copy's test binary differently.
    fn toolchain_cargo() -> PathBuf {
        let sysroot = Command::new("rustc")
            .args(["--print", "sysroot"])
            .output()
            .unwrap();
        assert!(sysroot.status.success());
        Path::new(std::str::from_utf8(&sysroot.stdout).unwrap().trim())
            .join("bin")
            .join("cargo")
    }

    fn wrapped_fault(dir: &TempDir, wrapper: &Path) -> Command {
        let mut cmd = cli(dir, "fault");
        cmd.env("CARGO", wrapper)
            .env("VERIFICABLE_TEST_ENV", "REAL_CARGO")
            .env("REAL_CARGO", toolchain_cargo())
            .env("VERIFICABLE_INCREMENTAL", "on")
            .env("VERIFICABLE_INCREMENTAL_DIR", dir.path().join("results"))
            .arg("--json");
        cmd
    }

    #[test]
    fn campaigns_check_the_selected_home_and_keep_project_and_test_inputs() {
        let dir = project();
        let root = dir.path().join("project");
        let home = dir.path().join("PRIVATE-home");
        let user = dir.path().join("user");
        fs::create_dir_all(user.join(".cargo")).unwrap();
        fs::write(user.join(".cargo/config"), "build.rustc='PRIVATE'").unwrap();
        fs::create_dir(&home).unwrap();
        fs::create_dir(root.join(".cargo")).unwrap();
        fs::write(root.join(".cargo/config"), "[env]\nLOCAL='yes'").unwrap();
        fs::write(
            root.join("src/lib.rs"),
            SOURCE.replace(
                "assert!(load().is_ok());",
                r#"assert_eq!(env!("LOCAL"), "yes"); let _ = load();"#,
            ),
        )
        .unwrap();
        let wrapper = dir.path().join("selected");
        executable(
            &wrapper,
            r#"#!/bin/sh
set -eu
case "$CARGO_HOME" in /*) ;; *) exit 1 ;; esac
test "$CARGO_HOME" -ef "$(dirname "$0")/PRIVATE-home"
echo "$1" >> "$0.log"
exec "$REAL_CARGO" "$@"
"#,
        );
        let mut command = wrapped_fault(&dir, &wrapper);
        command
            .env("HOME", &user)
            .env("CARGO_HOME", "../PRIVATE-home")
            .arg("--action")
            .arg("fail");
        let run = command.output().unwrap();
        assert_eq!(run.status.code(), Some(6), "{run:?}");
        let log = wrapper.with_extension("log");
        assert!(fs::read_to_string(&log).unwrap().contains("test"));
        fs::remove_file(&log).unwrap();

        fs::write(home.join("config"), "build.rustflags=['PRIVATE-flag']").unwrap();
        for method in ["fault", "mutate"] {
            let mut cmd = cli(&dir, method);
            cmd.env("HOME", &user)
                .env("CARGO_HOME", "../PRIVATE-home")
                .env("CARGO", &wrapper);
            let plain = cmd.output().unwrap();
            assert_eq!(plain.status.code(), Some(3), "{plain:?}");
            let text = String::from_utf8([plain.stdout, plain.stderr].concat()).unwrap();
            for detail in [
                "CARGO_HOME/config",
                "build.rustflags",
                "separate CARGO_HOME",
            ] {
                assert!(text.contains(detail), "{text}");
            }
            assert!(!text.contains("PRIVATE-flag"), "{text}");
            let json = cmd.arg("--json").output().unwrap();
            assert_eq!(json.status.code(), Some(3), "{json:?}");
            let report: Value = serde_json::from_slice(&json.stdout).unwrap();
            assert_eq!(report["summary"]["attempted"], 0, "{report}");
            assert!(!String::from_utf8_lossy(&json.stdout).contains("PRIVATE"));
            assert!(!String::from_utf8_lossy(&json.stderr).contains("PRIVATE"));
            assert!(!log.exists());
        }
    }

    #[test]
    fn the_location_of_an_explicit_cargo_wrapper_is_a_build_input() {
        let dir = project();
        fs::write(
            dir.path().join("project/src/lib.rs"),
            SOURCE.replace("assert!(load().is_ok());", "let _ = load();"),
        )
        .unwrap();
        let good = dir.path().join("good");
        let full = dir.path().join("full");
        let wrapper = r#"#!/bin/sh
case "$0:$1" in
    */full:test) echo 'No space left on device' >&2; exit 101 ;;
esac
exec "$REAL_CARGO" "$@"
"#;
        for path in [&good, &full] {
            executable(path, wrapper);
        }
        let run = |path| {
            let out = wrapped_fault(&dir, path)
                .args(["--action", "fail"])
                .output()
                .unwrap();
            serde_json::from_slice::<Value>(&out.stdout).unwrap()
        };
        assert_eq!(run(&good)["exit_code"], 6);
        assert_eq!(run(&good)["incremental"]["reused"], 3);
        let bad = run(&full);
        assert_eq!(bad["exit_code"], 3, "{bad}");
        assert_eq!(bad["cause"], "disk_full");
    }

    #[test]
    fn an_expired_cargo_probe_keeps_a_confirmed_failure_on_resume() {
        let dir = project();
        let cargo = dir.path().join("cargo");
        executable(
            &cargo,
            r#"#!/bin/sh
if [ "$1" = --version ] && [ -f "$0.delay" ]; then sleep 5; fi
exec "$REAL_CARGO" "$@"
"#,
        );
        let first = wrapped_fault(&dir, &cargo)
            .args(["--limit", "1"])
            .output()
            .unwrap();
        let data: Value = serde_json::from_slice(&first.stdout).unwrap();
        assert_eq!(data["exit_code"], 7, "{data}");
        assert_eq!(data["resume"]["checkpointed"], true);
        let saved = dir.path().join("prior.json");
        fs::write(&saved, first.stdout).unwrap();
        fs::write(dir.path().join("cargo.delay"), "").unwrap();
        let next = wrapped_fault(&dir, &cargo)
            .args(["--timeout", "1", "--resume"])
            .arg(&saved)
            .output()
            .unwrap();
        let resumed: Value = serde_json::from_slice(&next.stdout).unwrap();
        assert_eq!(resumed["timed_out"], true, "{resumed}");
        assert_eq!(resumed["exit_code"], 7, "{resumed}");
        assert_eq!(resumed["attempts"], data["attempts"]);
        assert_eq!(resumed["remaining"], data["remaining"]);
    }

    // One valid edit, independent of the optional cargo-mutants installation.
    const BACKEND: &str = r#"#!/bin/sh
if [ "$2" = --version ]; then echo cargo-mutants 27.1.0; exit; fi
cat <<'END'
[{
    "name":"src/lib.rs:2:5: replace cap -> u8 with 0", "package":"sample", "file":"src/lib.rs",
    "function":{"function_name":"cap","return_type":"-> u8",
        "span":{"start":{"line":1,"column":1},"end":{"line":3,"column":2}}},
    "genre":"FnValue","replacement":"0",
    "span":{"start":{"line":2,"column":5},"end":{"line":2,"column":17}},
    "diff":"--- src/lib.rs\n+++ replace cap -> u8 with 0\n@@ -2 +2 @@\n-    input.min(1)\n+    0 /* ~ changed by cargo-mutants ~ */\n"
}]
END
"#;

    fn scripted(dir: &TempDir, command: &str, script: &str) -> Command {
        let cargo = dir.path().join("full.sh");
        executable(&cargo, script);
        let path = env::var_os("PATH").unwrap();
        let search = std::iter::once(dir.path().to_owned()).chain(env::split_paths(&path));
        let mut cmd = cli(dir, command);
        cmd.env("PATH", env::join_paths(search).unwrap())
            .env("CARGO", cargo);
        cmd
    }

    const FULL: &str = r#"#!/bin/sh
echo "error: failed to write target/debug" >&2
echo "Caused by:" >&2
echo "  No space left on device (os error 28)" >&2
exit 101
"#;

    #[test]
    fn both_commands_report_only_a_safe_cause_in_json() {
        let dir = project();
        executable(&dir.path().join("cargo-mutants"), BACKEND);
        for (script, cause, detail) in [
            (FULL, "disk_full", "No space left on device"),
            (
                "#!/bin/sh\necho 'error: no matching package named `PRIVATE` found' >&2\nexit 101\n",
                "offline_dependency",
                "no matching package named",
            ),
            (
                "#!/bin/sh\necho 'error: the lock file /PRIVATE/Cargo.lock needs to be updated but --locked was passed' >&2\nexit 101\n",
                "lockfile",
                "/PRIVATE/Cargo.lock",
            ),
            (
                "#!/bin/sh\nprintf 'error: /PRIVATE/\\033[31m\\r\\377unexpected failure\\n' >&2\nexit 101\n",
                "unknown",
                "unexpected failure",
            ),
        ] {
            let fault = failure(&mut scripted(&dir, "fault", script), cause, detail);
            assert_eq!(fault["summary"]["attempted"], 0);
            let mutation = failure(&mut scripted(&dir, "mutate", script), cause, detail);
            assert_eq!(mutation["baseline"]["status"], "error");
            assert_eq!(mutation["baseline"]["cause"], cause);
            assert_eq!(mutation["mutants"][0]["status"], "not_run");
            assert!(mutation["mutants"][0].get("cause").is_none());
        }
    }

    #[test]
    fn discovery_can_fail_before_the_first_cargo_trial() {
        let dir = project();
        executable(
            &dir.path().join("cargo-mutants"),
            "#!/bin/sh\nif [ \"$2\" = --version ]; then echo cargo-mutants 27.1.0; exit; fi\necho 'ERROR cargo locate-project failed in /PRIVATE' >&2\nexec \"$CARGO\" locate-project\n",
        );
        let result = failure(
            &mut scripted(&dir, "mutate", FULL),
            "disk_full",
            "No space left on device",
        );
        assert!(result["baseline"].is_null());
        assert_eq!(result["summary"]["attempted"], 0);
    }

    #[test]
    fn package_discovery_for_observers_keeps_stderr_out_of_json() {
        let dir = project();
        executable(&dir.path().join("cargo-mutants"), BACKEND);
        let script = r#"#!/bin/sh
if [ "$1" = metadata ]; then
    echo 'error: no matching package named `PRIVATE` found' >&2
    exit 101
fi
exec "$REAL_CARGO" "$@"
"#;
        let mut cmd = scripted(&dir, "mutate", script);
        cmd.env("VERIFICABLE_TEST_ENV", "REAL_CARGO")
            .env("REAL_CARGO", toolchain_cargo())
            .arg("--pbt");
        let result = failure(&mut cmd, "offline_dependency", "no matching package named");
        assert_eq!(result["baseline"]["status"], "passed");
        assert_eq!(result["summary"]["attempted"], 0);
        assert_eq!(result["mutants"][0]["status"], "not_run");
    }

    #[test]
    fn a_failed_mutant_build_never_counts_as_a_detection() {
        let dir = project();
        executable(&dir.path().join("cargo-mutants"), BACKEND);
        let script = r#"#!/bin/sh
if grep -q 'input.min(1)' src/lib.rs; then
    echo '{"reason":"build-finished","success":true}'
    echo 'running 1 test'
    echo 'test check ... ok'
    echo 'test result: ok. 1 passed; 0 failed; 0 ignored;'
    exit 0
fi
echo '{"reason":"build-finished","success":false}'
echo 'running 1 test'
echo 'test check ... FAILED'
echo 'test result: FAILED. 0 passed; 1 failed; 0 ignored;'
echo 'error: /PRIVATE No space left on device' >&2
exit 101
"#;
        let result = failure(
            &mut scripted(&dir, "mutate", script),
            "disk_full",
            "No space left on device",
        );
        assert_eq!(result["baseline"]["status"], "passed");
        assert!(result["baseline"].get("cause").is_none());
        assert_eq!(result["mutants"][0]["status"], "error");
        assert_eq!(result["mutants"][0]["cause"], "disk_full");
        assert_eq!(result["summary"]["error"], 1);
    }

    #[test]
    fn a_failed_build_on_the_second_injection_cannot_confirm_a_failed_test() {
        let dir = project();
        // Real tests pass on the original and fail on the first injection.
        // Let only the repeat run out of space before it can run any tests.
        let script = r#"#!/bin/sh
case "$VERIFICABLE_FAULT_POLICY" in
    *" 1 fail")
        if [ -f "$0.first" ]; then
            rm "$0.first" || exit 1
            echo 'error: /PRIVATE No space left on device' >&2
            exit 101
        fi
        touch "$0.first" || exit 1
        ;;
esac
exec "$REAL_CARGO" "$@"
"#;
        let mut cmd = scripted(&dir, "fault", script);
        cmd.env("VERIFICABLE_TEST_ENV", "REAL_CARGO")
            .env("REAL_CARGO", toolchain_cargo())
            .args(["--action", "fail"]);
        let report = failure(&mut cmd, "disk_full", "No space left on device");
        assert_eq!(report["original_tests"], 1);
        assert_eq!(report["summary"]["attempted"], 1);
        assert_eq!(report["summary"]["incomplete"], 1);
        assert_eq!(report["attempts"][0]["status"], "interrupted");
        assert!(report["attempts"][0].get("failed_tests").is_none());
    }
}
