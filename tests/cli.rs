use std::{fs, process::Command};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    command.arg("verificable");
    command
}

#[test]
fn information_flags_only_succeed_alone() {
    for flag in ["-h", "--help", "-V", "--version"] {
        let output = cli().arg(flag).output().unwrap();
        assert!(output.status.success());
        assert!(!String::from_utf8_lossy(&output.stdout).contains("replayed "));
        for arguments in [["bad.rs", flag], [flag, "bad.rs"], ["--verbose", flag]] {
            let output = cli().args(arguments).output().unwrap();
            assert_eq!(output.status.code(), Some(2), "{arguments:?}");
            assert!(output.stdout.is_empty());
        }
    }
}

#[test]
fn separator_turns_a_leading_dash_into_a_path() {
    let dir = tempfile::tempdir().unwrap();
    for name in ["-case.rs", "--help", "--version"] {
        fs::write(dir.path().join(name), "fn no_contract(x: u8) -> u8 { x }").unwrap();
        let output = cli()
            .args(["--", name])
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&output.stderr).contains("no_contract needs"));
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn missing_tool_cannot_attest_an_input() {
    let output = cli()
        .env("PATH", "")
        .arg("cases/packet.rs")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&output.stderr).contains("cannot start hax"));
    assert!(output.stdout.is_empty());
}
