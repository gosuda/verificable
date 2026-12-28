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
        }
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
    for name in ["-case.rs", "--help", "--version", "--print-skill"] {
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
    for flags in [vec![], vec!["--no-cache"]] {
        let output = cli()
            .env("PATH", "")
            .args(flags)
            .arg("cases/packet.rs")
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(3));
        assert!(String::from_utf8_lossy(&output.stderr).contains("cannot start hax"));
        assert!(output.stdout.is_empty());
    }
}
