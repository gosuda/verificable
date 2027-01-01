//! Command-level checks for disposable builds. The CI smoke test also
//! exercises real cargo-mutants and the pinned fork.
#![cfg(unix)]

use rustix::process::{Pid, Signal, kill_process};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::Read,
    os::unix::{fs::PermissionsExt, process::ExitStatusExt},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};
use tempfile::TempDir;

const FORK: &str = r#"
if [ "$1" = --version ]; then
    echo 'cargo 1.102.0 (huacnlee/cargo 0.103.0-6, https://huacnlee.github.io/cargo/)'
    echo version >> "$CONTROL/probes"
    exit
fi
touch "$CONTROL/fork-used"
exit 97
"#;

const FAULT: &[&str] = &["fault", "--run", "--lib", "--action", "fail"];

fn script(path: &Path, body: &str) {
    fs::write(path, format!("#!/bin/sh\nset -eu\n{body}\n")).unwrap();
    fs::set_permissions(path, fs::Permissions::from_mode(0o700)).unwrap();
}

struct Project {
    _dir: TempDir,
    root: PathBuf,
}

impl Project {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().canonicalize().unwrap();
        for name in ["project/src", "bin", "tmp", "home/targets"] {
            fs::create_dir_all(root.join(name)).unwrap();
        }
        fs::write(root.join("home/targets/keep"), "unrelated").unwrap();
        fs::write(
            root.join("project/Cargo.toml"),
            "[package]\nname='store'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
        )
        .unwrap();
        fs::write(
            root.join("project/Cargo.lock"),
            "version=4\n[[package]]\nname='store'\nversion='0.1.0'\n",
        )
        .unwrap();
        fs::write(
            root.join("project/src/lib.rs"),
            "pub fn load() -> Result<u8, &'static str> { Ok(42) }\n#[test] fn lookup() { let _ = load(); }\n",
        )
        .unwrap();
        script(&root.join("bin/cargo"), FORK);
        Self { _dir: dir, root }
    }

    fn command(&self, args: &[&str]) -> Command {
        let path = env::var_os("PATH").unwrap();
        let dirs = std::iter::once(self.root.join("bin")).chain(env::split_paths(&path));
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        cmd.current_dir(self.root.join("project"))
            .env("PATH", env::join_paths(dirs).unwrap())
            .env("CARGO", self.root.join("bin/cargo"))
            .env("CARGO_HOME", self.root.join("home"))
            .env("RUSTUP_TOOLCHAIN", "selected")
            .env("TMPDIR", self.root.join("tmp"))
            .env(
                "VERIFICABLE_TEST_ENV",
                "CONTROL,OFFICIAL,SYSROOT,REAL_CARGO",
            )
            .env("CONTROL", &self.root)
            .env("VERIFICABLE_INCREMENTAL", "off")
            .arg("verificable")
            .args(args)
            .arg("--json");
        cmd
    }

    fn clean(&self) {
        assert!(!self.root.join("fork-used").exists());
        assert!(!self.root.join("project/target").exists());
        assert_eq!(self.root.join("tmp").read_dir().unwrap().count(), 0);
        let cache = self.root.join("home/targets");
        assert_eq!(cache.read_dir().unwrap().count(), 1);
        assert_eq!(fs::read(cache.join("keep")).unwrap(), b"unrelated");
    }

    fn run(&self, command: &mut Command, code: i32) -> Value {
        let result = command.output().unwrap();
        assert_eq!(result.status.code(), Some(code), "{result:?}");
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["exit_code"], code);
        self.clean();
        report
    }
}

fn sysroot() -> PathBuf {
    let output = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    assert!(output.status.success());
    PathBuf::from(String::from_utf8(output.stdout).unwrap().trim_end())
}

#[test]
fn the_selected_toolchain_supplies_cargo_for_discovery_and_every_test_copy() {
    let p = Project::new();
    let official = sysroot().join("bin/cargo");
    script(
        &p.root.join("bin/rustup"),
        r#"
        [ "$*" = "which cargo" ]
        [ "$RUSTUP_AUTO_INSTALL" = 0 ]
        [ "$RUSTUP_TOOLCHAIN" = selected ]
        echo "$OFFICIAL"
    "#,
    );
    // PATH alone must not override the selected toolchain.
    script(&p.root.join("bin/rustc"), "exit 99");
    script(
        &p.root.join("bin/cargo-mutants"),
        r#"
        [ "$CARGO" = "$OFFICIAL" ]
        [ "$(command -v cargo)" = "$OFFICIAL" ]
        case "$2" in
            --version) echo 'cargo-mutants 27.1.0' ;;
            --list) echo '[]' ;;
            *) exit 98 ;;
        esac
    "#,
    );
    for (args, code) in [(FAULT, 6), (&["mutate", "--list"][..], 0)] {
        let mut cmd = p.command(args);
        cmd.env("OFFICIAL", &official)
            .env("CARGO_CFG_TARGET_ARCH", "inherited");
        let report = p.run(&mut cmd, code);
        if code == 6 {
            assert_eq!(report["summary"]["passed"], 1, "{report}");
        }
    }
    // Without rustup selection the compiler on PATH supplies the sysroot.
    script(
        &p.root.join("bin/rustc"),
        r#"
        [ "$*" = "--print sysroot" ]
        echo "$SYSROOT"
    "#,
    );
    p.run(
        p.command(&["mutate", "--list"])
            .env_remove("CARGO")
            .env_remove("RUSTUP_TOOLCHAIN")
            .env("SYSROOT", sysroot())
            .env("OFFICIAL", &official),
        0,
    );
    assert_eq!(
        fs::read_to_string(p.root.join("probes")).unwrap(),
        "version\nversion\nversion\n"
    );
}

#[test]
fn a_changed_toolchain_cargo_cannot_reuse_a_success_from_the_same_fork() {
    let p = Project::new();
    let bin = p.root.join("selected toolchain/bin");
    fs::create_dir_all(&bin).unwrap();
    let real = sysroot().join("bin");
    std::os::unix::fs::symlink(real.join("rustc"), bin.join("rustc")).unwrap();
    script(&p.root.join("bin/rustup"), "echo \"$OFFICIAL\"");
    let cargo = bin.join("cargo");
    script(
        &cargo,
        r#"
        if [ "$1" != --version ] && [ "$0" = "$CONTROL/other/bin/cargo" ]; then exit 101; fi
        exec "$REAL_CARGO" "$@"
    "#,
    );
    let run = |tool: &Path, code| {
        p.run(
            p.command(FAULT)
                .env("VERIFICABLE_INCREMENTAL", "on")
                .env("VERIFICABLE_INCREMENTAL_DIR", p.root.join("results"))
                .env("OFFICIAL", tool)
                .env("REAL_CARGO", real.join("cargo")),
            code,
        )
    };
    assert_eq!(run(&cargo, 6)["incremental"]["stored"], 3);
    assert_eq!(run(&cargo, 6)["incremental"]["reused"], 3);
    let other = p.root.join("other/bin");
    fs::create_dir_all(&other).unwrap();
    std::os::unix::fs::symlink(real.join("rustc"), other.join("rustc")).unwrap();
    fs::copy(&cargo, other.join("cargo")).unwrap();
    assert_eq!(run(&other.join("cargo"), 3)["incremental"]["reused"], 0);
    script(
        &cargo,
        r#"
        if [ "$1" = --version ]; then exec "$REAL_CARGO" "$@"; fi
        exit 101
    "#,
    );
    assert_eq!(run(&cargo, 3)["incremental"]["reused"], 0);
}

#[test]
fn an_explicit_wrapper_keeps_the_build_error_even_if_it_forwards_version() {
    let p = Project::new();
    let wrapper = p.root.join("full.sh");
    script(
        &wrapper,
        r#"
        echo "$1" >> "$CONTROL/calls"
        if [ "$1" = --version ]; then exec cargo --version; fi
        echo 'error: failed to write target/debug' >&2
        echo 'Caused by:' >&2
        echo '  No space left on device (os error 28)' >&2
        exit 101
    "#,
    );
    p.run(p.command(&["fault", "--list"]).env("CARGO", &wrapper), 0);
    assert!(!p.root.join("calls").exists());
    let report = p.run(p.command(FAULT).env("CARGO", &wrapper), 3);
    assert_eq!(report["summary"]["failed"], 0);
    assert_eq!(report["summary"]["injected"], 0);
    fs::copy(&wrapper, p.root.join("project/cargo")).unwrap();
    p.run(p.command(FAULT).env("CARGO", "./cargo"), 3);
    assert_eq!(
        fs::read_to_string(p.root.join("calls")).unwrap(),
        "test\ntest\n"
    );
}

#[test]
fn a_failed_version_probe_cannot_replace_the_actual_cargo_diagnostic() {
    let p = Project::new();
    script(
        &p.root.join("bin/cargo"),
        r#"
        echo "$1" >> "$CONTROL/calls"
        echo 'No space left on device (os error 28)' >&2
        exit 101
    "#,
    );
    p.run(&mut p.command(FAULT), 3);
    assert_eq!(
        fs::read_to_string(p.root.join("calls")).unwrap(),
        "--version\ntest\n"
    );
}

#[test]
fn a_missing_malformed_or_forked_replacement_never_starts_a_build() {
    let p = Project::new();
    let dir = p.root.join("toolchain/bin");
    fs::create_dir_all(&dir).unwrap();
    script(&dir.join("rustc"), "exit 98");
    script(&p.root.join("bin/rustc"), "exit 98");
    script(&p.root.join("bin/rustup"), "echo \"$OFFICIAL\"");
    for path in [
        "bin/cargo".into(),
        dir.join("cargo"),
        p.root.join("bin/cargo"),
    ] {
        p.run(p.command(FAULT).env("OFFICIAL", path), 3);
    }
    for probe in [
        "echo unrelated",
        "echo 'cargo 1.100.1'; exit 1",
        "echo 'cargo malformed'",
    ] {
        script(
            &dir.join("cargo"),
            &format!(
                "if [ \"$1\" = --version ]; then {probe}; else touch \"$CONTROL/fork-used\"; fi"
            ),
        );
        p.run(p.command(FAULT).env("OFFICIAL", dir.join("cargo")), 3);
    }
}

#[test]
fn version_checks_and_tests_share_the_timeout() {
    let p = Project::new();
    script(&p.root.join("bin/rustup"), "exec /bin/sleep 30");
    let start = Instant::now();
    let report = p.run(p.command(FAULT).args(["--timeout", "1"]), 124);
    assert!(start.elapsed() < Duration::from_secs(10));
    assert_eq!(report["summary"]["injected"], 0);
}

#[test]
fn interrupt_and_termination_stop_children_before_cleaning_the_build_and_journal() {
    for signal in [Signal::INT, Signal::TERM] {
        let p = Project::new();
        let wrapper = p.root.join("build.sh");
        script(
            &wrapper,
            r#"
            if [ -z "${VERIFICABLE_FAULT_CAPTURE:-}" ]; then
                echo '{"reason":"build-finished","success":true}'
                echo 'running 1 test'
                echo 'test lookup ... ok'
                echo 'test result: ok. 1 passed; 0 failed; 0 ignored;'
                exit
            fi
            test -d "$VERIFICABLE_FAULT_CAPTURE"
            ln -s "$CARGO_HOME/targets" "$CARGO_TARGET_DIR/cache-link"
            exec 3> "$CONTROL/alive"
            /bin/sleep 30 &
            wait
        "#,
        );
        let alive = p.root.join("alive");
        assert!(
            Command::new("mkfifo")
                .arg(&alive)
                .status()
                .unwrap()
                .success()
        );
        let mut cli = p
            .command(FAULT)
            .env("CARGO", &wrapper)
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let (send, recv) = mpsc::channel();
        thread::spawn(move || {
            let mut reader = File::open(alive).unwrap();
            send.send(()).unwrap();
            reader.read_to_end(&mut Vec::new()).unwrap();
            send.send(()).unwrap();
        });
        let limit = Duration::from_secs(10);
        recv.recv_timeout(limit).expect("observation did not start");
        kill_process(Pid::from_child(&cli), signal).unwrap();
        assert_eq!(cli.wait().unwrap().signal(), Some(signal.as_raw()));
        recv.recv_timeout(limit)
            .expect("descendant still holds pipe");
        let start = Instant::now();
        while p.root.join("tmp").read_dir().unwrap().count() != 0 && start.elapsed() < limit {
            thread::sleep(Duration::from_millis(20));
        }
        p.clean();
    }
}
