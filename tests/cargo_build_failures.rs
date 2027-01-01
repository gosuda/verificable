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
    use std::{env, os::unix::fs::PermissionsExt, path::Path};

    fn executable(path: &Path, script: &str) {
        fs::write(path, script).unwrap();
        fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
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
        cmd.env("REAL_CARGO", env!("CARGO")).arg("--pbt");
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
        cmd.env("REAL_CARGO", env!("CARGO"))
            .args(["--action", "fail"]);
        let report = failure(&mut cmd, "disk_full", "No space left on device");
        assert_eq!(report["original_tests"], 1);
        assert_eq!(report["summary"]["attempted"], 1);
        assert_eq!(report["summary"]["incomplete"], 1);
        assert_eq!(report["attempts"][0]["status"], "interrupted");
        assert!(report["attempts"][0].get("failed_tests").is_none());
    }
}
