use serde_json::Value;
use std::{fs, path::Path, process::Command};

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
            assert!(stdout.contains("[--strict|--function NAME] [--edition 2021|2024]"));
            assert!(stdout.contains("[--recheck [--edition 2021|2024]] [--function NAME]"));
            assert!(stdout.contains("5 review required"));
            for flag in ["--inspect", "--check-calls", "--incremental", "--fresh"] {
                assert!(stdout.contains(flag), "missing {flag}");
            }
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
        "--edition",
        "--inspect",
        "--incremental",
        "--fresh",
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
fn inspecting_rejects_invalid_modes_and_never_leaks_unverified_code() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(
        dir.path().join("private.rs"),
        "pub fn PRIVATE(n: u8) -> u8 { n }",
    )
    .unwrap();
    for args in [
        &["scan", "--inspect", "private.rs"][..],
        &["--inspect", "--inspect", "private.rs"],
        &["test", "--inspect", "private.rs"],
        &["--inspect", "--incremental", "--fresh", "private.rs"],
        &["--inspect"],
    ] {
        let out = cli().current_dir(dir.path()).args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?} {out:?}");
        assert!(out.stdout.is_empty());
    }
    let file = "private.rs";
    let out = cli()
        .current_dir(dir.path())
        .args(["--inspect", "--json", "--function", "absent", file])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["verified"], false);
    assert_eq!(row["replayed"], 0);
    assert!(row.get("inspection").is_none());
    assert!(!row.to_string().contains("n: u8"));
}

// Keep the subject manifest for inspection but never use installed proof tools.
fn proof_error(dir: &Path, args: &[&str], code: i32) -> Value {
    let out = cli()
        .current_dir(dir)
        .env("PATH", dir)
        .env("CARGO_HOME", dir)
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{args:?} {out:?}");
    let v: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["exit_code"], code);
    assert_eq!(v["verified"], false);
    assert_eq!(v["file_verified"], false);
    assert_eq!(v["replayed"], 0);
    assert!(!v.to_string().contains("PRIVATE"));
    assert!(!String::from_utf8_lossy(&out.stderr).contains("PRIVATE"));
    if code == 2 {
        assert_eq!(v["status"], "input_error");
        assert!(!dir.join("proof").exists());
    }
    v
}

#[test]
fn each_proof_mode_prepares_the_requested_edition_for_extraction() {
    for (flags, scope, strict) in [
        (&[][..], "file", false),
        (&["--strict"], "file", true),
        (&["--function", "increment"], "function", false),
    ] {
        for (edition, year) in [
            (&[][..], "2024"),
            (&["--edition", "2021"], "2021"),
            (&["--edition", "2024"], "2024"),
        ] {
            let workspace = verificable::Workspace::create(None).unwrap();
            let dir = workspace.dir();
            fs::write(dir.join("file.rs"), include_str!("../cases/packet.rs")).unwrap();
            let args = [flags, edition, &["file.rs", "--keep", "proof"]].concat();
            let report = proof_error(dir, &args, 3);
            assert_eq!(report["edition"], year);
            assert_eq!(report["scope"], scope);
            assert_eq!(report["strict"], strict);
            assert_eq!(report["status"], "tool_error");
            let manifest = fs::read_to_string(dir.join("proof/Cargo.toml")).unwrap();
            let manifest: toml::Table = toml::from_str(&manifest).unwrap();
            assert_eq!(manifest["package"]["edition"].as_str(), Some(year));
        }
    }
}

#[test]
fn invalid_proof_editions_are_usage_errors_before_reading_or_creating_a_workspace() {
    let dir = tempfile::tempdir().unwrap();
    for flags in [
        &["--edition", "2018"][..],
        &["--edition", "2015"],
        &["--edition", "PRIVATE"],
        &["--edition", "2021", "--edition", "2024"],
        &["--edition", "2024", "--edition", "2024"],
        &["--edition"],
    ] {
        let args = [&["--keep", "proof", "PRIVATE.rs"][..], flags].concat();
        let v = proof_error(dir.path(), &args, 2);
        assert_eq!(v["error"]["kind"], "usage");
        assert_eq!(v.get("edition"), Some(&Value::Null));
        let message = v["error"]["message"].as_str().unwrap();
        assert!(message.contains("--edition"), "{message}");
        if flags.contains(&"2018") {
            assert!(message.contains("2021 or 2024") && message.contains("testing only"));
        }
    }
}

#[test]
fn a_missing_keep_directory_cannot_turn_an_edition_into_a_filename() {
    let workspace = verificable::Workspace::create(None).unwrap();
    let dir = workspace.dir();
    fs::write(dir.join("2018"), "fn ident(x: u8) -> u8 { x }").unwrap();
    let v = proof_error(dir, &["--keep", "--edition", "2018"], 2);
    assert_eq!(v["error"]["kind"], "usage");
    assert!(v["edition"].is_null());
    assert!(!dir.join("--edition").exists());
    let args = ["--keep", "./--edition", "--edition", "2021", "2018"];
    let v = proof_error(dir, &args, 3);
    assert_eq!(v["edition"], "2021");
    assert!(dir.join("--edition/Cargo.toml").is_file());
}

#[test]
fn valid_edition_survives_read_and_input_errors_without_a_proof() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("invalid.rs"), "fn /* PRIVATE */").unwrap();
    fs::write(
        dir.path().join("blocked.rs"),
        "mod hidden; fn ident(x: u8) -> u8 { x }",
    )
    .unwrap();
    for (file, kind) in [
        ("PRIVATE.rs", "read"),
        ("invalid.rs", "syntax"),
        ("blocked.rs", "input"),
    ] {
        let args = [file, "--edition", "2021", "--strict", "--keep", "proof"];
        let v = proof_error(dir.path(), &args, 2);
        assert_eq!(v["edition"], "2021");
        assert_eq!(v["strict"], true);
        assert_eq!(v["error"]["kind"], kind);
    }
}

#[test]
fn scan_is_still_edition_independent() {
    let out = cli()
        .args(["scan", "--json", "cases/packet.rs"])
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let scan: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(scan["status"], "scan");
    assert_eq!(scan["verified"], false);
    assert!(scan.get("edition").is_none());
    let out = cli()
        .args(["scan", "--edition", "2021", "--json", "cases/packet.rs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(out.stdout.is_empty());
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
