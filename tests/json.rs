//! CLI protocol checks that run without a proof toolchain.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};

const PLAIN: &str = "fn ident(x: u8) -> u8 { x }";
const PACKET: &str = include_str!("../cases/packet.rs");

fn run(dir: &Path, args: &[&str], input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(dir)
        .env("PATH", dir)
        .env("CARGO_HOME", dir)
        .arg("verificable")
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn rejected(out: Output, code: i32, status: &str, kind: &str) -> Value {
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["exit_code"], code);
    assert_eq!(v["status"], status);
    assert_eq!(v["error"]["kind"], kind);
    assert_eq!(v["verified"], false);
    assert_eq!(v["file_verified"], false);
    assert_eq!(v["theorems"], json!([]));
    assert_eq!(v["rungs"], json!([]));
    assert_eq!(v["replayed"], 0);
    for stream in [text.as_str(), &String::from_utf8_lossy(&out.stderr)] {
        assert!(!stream.contains("PRIVATE"), "{stream}");
    }
    v
}

#[test]
fn usage_and_read_errors_are_single_objects_even_before_a_scan() {
    let temp = tempfile::tempdir().unwrap();
    for args in [
        &["--json"][..],
        &["--json", "--json", "-"],
        &["--strict", "--function", "f", "--json", "-"],
        &["--timeout", "0", "--json", "-"],
    ] {
        let v = rejected(run(temp.path(), args, ""), 2, "input_error", "usage");
        assert!(v["scope"].is_null());
        assert_eq!(v["targets"], json!([]));
    }
    let out = run(temp.path(), &["--json", "PRIVATE-file.rs"], "");
    rejected(out, 2, "input_error", "read");
    let out = run(temp.path(), &["--json", "-"], "fn /* PRIVATE */");
    rejected(out, 2, "input_error", "syntax");
}

#[test]
fn scan_and_literal_paths_keep_their_original_meaning() {
    let temp = tempfile::tempdir().unwrap();
    fs::write(temp.path().join("--json"), PLAIN).unwrap();
    let scan = run(temp.path(), &["scan", "--json", "--", "--json"], "");
    assert!(scan.status.success());
    assert_eq!(
        serde_json::from_slice::<Value>(&scan.stdout).unwrap(),
        verificable::scan(PLAIN, None).unwrap().json()
    );
    let plain = run(temp.path(), &["--", "--json"], "");
    assert_eq!(plain.status.code(), Some(3));
    assert!(plain.stdout.is_empty());
}

#[test]
fn blocked_assumptions_and_strict_rejections_never_start_tools() {
    let temp = tempfile::tempdir().unwrap();
    for (prefix, status) in [("", "impossible"), ("type u8 = u16; ", "unknown")] {
        let src = format!(
            "{prefix}#[hax_lib::requires(x > 255)] #[hax_lib::ensures(|r| r == x)] {PLAIN}"
        );
        let out = run(temp.path(), &["--json", "--keep", "unused", "-"], &src);
        let v = rejected(out, 2, "input_error", "input");
        assert_eq!(v["targets"][0]["precondition"]["status"], status);
        assert!(!v["blockers"].as_array().unwrap().is_empty());
        assert!(!temp.path().join("unused").exists());
    }
    let src = format!("mod external; {PLAIN}");
    let out = run(temp.path(), &["--json", "--strict", "-"], &src);
    let v = rejected(out, 2, "input_error", "input");
    assert_eq!(v["strict"], true);
    assert_eq!(v["excluded"][0]["name"], "external");
}

#[test]
fn unresolved_arithmetic_cannot_start_a_proof() {
    let temp = tempfile::tempdir().unwrap();
    let src = format!("#[hax_lib::requires(x * x == 3)] #[hax_lib::ensures(|r| r == x)] {PLAIN}");
    for flags in [&[][..], &["--strict"], &["--function", "ident"]] {
        let args = [flags, &["--json", "--keep", "unused", "-"]].concat();
        let v = rejected(run(temp.path(), &args, &src), 2, "input_error", "input");
        assert_eq!(v["targets"][0]["precondition"]["status"], "panics");
        assert!(!temp.path().join("unused").exists());
    }
}

#[test]
fn launch_failure_preserves_selection_witness_and_keep_inventory() {
    let temp = verificable::Workspace::create(None).unwrap();
    let src = format!("// PRIVATE source\n{PACKET}");
    let args = [
        "--function",
        "increment",
        "--json",
        "--verbose",
        "--keep",
        "held",
        "-",
    ];
    let out = run(temp.dir(), &args, &src);
    let kind = if cfg!(windows) { "evidence" } else { "launch" };
    let v = rejected(out, 3, "tool_error", kind);
    assert_eq!(v["scope"], "function");
    assert_eq!(
        v["targets"][0]["precondition"],
        json!({
            "status": "witness", "inputs": [{"name": "x", "value": "0"}]
        })
    );
    assert_eq!(v["excluded"][0]["name"], "valid_length");
    let saved: Value =
        serde_json::from_slice(&fs::read(temp.dir().join("held/selection.json")).unwrap()).unwrap();
    for field in ["scope", "targets", "excluded", "blockers", "excludes_debug"] {
        assert_eq!(v[field], saved[field]);
    }
    let out = run(
        temp.dir(),
        &["--strict", "--json", "--keep", "held", "-"],
        PACKET,
    );
    let v = rejected(out, 3, "tool_error", "io");
    assert_eq!(v["strict"], true);
    assert_eq!(v["targets"][1]["precondition"]["status"], "absent");
}

#[cfg(unix)]
#[test]
fn child_output_is_private_and_tool_evidence_and_timeout_are_distinct() {
    use std::os::unix::fs::PermissionsExt;
    let temp = tempfile::tempdir().unwrap();
    let hax = temp.path().join("cargo-hax");
    // Only the sleeping child is meant to exercise the short deadline.
    // A busy builder may need more than a second just to spawn the tool.
    for (script, timeout, code, status, kind) in [
        ("exit 17", "15", 3, "tool_error", "tool"),
        ("exit 0", "15", 3, "tool_error", "evidence"),
        ("exec /bin/sleep 5", "1", 124, "timeout", "timeout"),
    ] {
        fs::write(
            &hax,
            format!("#!/bin/sh\necho PRIVATE\necho PRIVATE >&2\n{script}\n"),
        )
        .unwrap();
        fs::set_permissions(&hax, fs::Permissions::from_mode(0o700)).unwrap();
        let out = run(
            temp.path(),
            &["--json", "--timeout", timeout, "--verbose", "-"],
            PLAIN,
        );
        let v = rejected(out, code, status, kind);
        if kind != "evidence" {
            assert_eq!(v["error"]["stage"], "hax");
        }
    }
}
