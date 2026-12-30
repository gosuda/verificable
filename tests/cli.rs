use std::{fs, process::Command};

fn cli() -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    command.arg("verificable");
    command
}

#[test]
fn information_flags_only_succeed_alone() {
    for flag in ["-h", "--help", "-V", "--version", "--print-skill"] {
        let output = cli().arg(flag).output().unwrap();
        assert!(output.status.success());
        let stdout = String::from_utf8(output.stdout).unwrap();
        assert!(
            !stdout
                .lines()
                .any(|line| line.starts_with("replayed ") || line.starts_with("verified "))
        );
        if flag == "--print-skill" {
            assert_eq!(stdout, include_str!("../skills/verificable/SKILL.md"));
            assert!(stdout.contains(concat!(
                "--version '=",
                env!("CARGO_PKG_VERSION"),
                "' verificable"
            )));
        } else if matches!(flag, "-h" | "--help") {
            assert!(stdout.contains(concat!("verificable@=", env!("CARGO_PKG_VERSION"))));
            assert!(stdout.contains("compare --baseline OLD.rs"));
            assert!(stdout.contains("[--recheck] [--function NAME] NEW.rs"));
            assert!(stdout.contains("5 review required"));
        } else {
            assert_eq!(
                stdout.trim(),
                concat!("verificable ", env!("CARGO_PKG_VERSION"))
            );
        }
        for arguments in [["bad.rs", flag], [flag, "bad.rs"], ["--verbose", flag]] {
            let output = cli().args(arguments).output().unwrap();
            assert_eq!(output.status.code(), Some(2), "{arguments:?}");
            assert!(output.stdout.is_empty());
        }
    }
}

#[test]
fn separator_treats_options_and_subcommands_as_literal_paths() {
    let dir = tempfile::tempdir().unwrap();
    for name in [
        "-case.rs",
        "--help",
        "--version",
        "--print-skill",
        "compare",
    ] {
        fs::write(
            dir.path().join(name),
            "#[hax_lib::requires(x > 0)] fn no_contract(x: u8) -> u8 { x }",
        )
        .unwrap();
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
    let home = tempfile::tempdir().unwrap();
    for flags in [vec![], vec!["--no-cache"]] {
        let output = cli()
            .env("PATH", "")
            .env("CARGO_HOME", home.path())
            .args(flags)
            .arg("cases/packet.rs")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        let diagnostic = String::from_utf8_lossy(&output.stderr);
        if cfg!(windows) {
            assert!(diagnostic.contains("WSL"));
            assert!(diagnostic.contains("cargo verificable doctor"));
        } else {
            assert!(diagnostic.contains("cannot start hax"));
        }
        assert!(output.stdout.is_empty());
    }
}

#[cfg(windows)]
#[test]
fn native_windows_never_attests_or_forwards_inputs() {
    let src = include_str!("../cases/packet.rs");
    assert!(verificable::scan(src, None).unwrap().blockers.is_empty());
    let dir = tempfile::tempdir().unwrap();
    let keep = dir.path().join("proof");
    let verifier = verificable::Verifier {
        keep: Some(keep.clone()),
        ..Default::default()
    };
    let err = verifier.verify_contracts(src).unwrap_err().to_string();
    assert!(err.contains("WSL"));
    assert!(err.contains(concat!("--version =", env!("CARGO_PKG_VERSION"))));
    for log in [
        "hax.log",
        "extract.log",
        "correspondence.log",
        "prove.log",
        "audit.log",
        "correspondence-replay.log",
        "spec-replay.log",
        "replay.log",
    ] {
        assert!(!keep.join(log).exists());
    }
}

#[test]
fn doctor_is_a_separate_offline_check_and_never_reports_proof_success() {
    let result = cli().env("PATH", "").arg("doctor").output().unwrap();
    assert_eq!(result.status.code(), Some(3));
    assert!(result.stdout.is_empty());
    let err = String::from_utf8(result.stderr).unwrap();
    assert!(err.contains("Local prerequisites only. No proof was run."));
    if cfg!(windows) {
        assert!(err.contains("WSL"));
    }
    for args in [
        ["doctor", "packet.rs"],
        ["doctor", "--version"],
        ["doctor", "--help"],
        ["doctor", "--json"],
        ["doctor", "--keep"],
    ] {
        let out = cli().args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(out.stdout.is_empty());
    }
}
