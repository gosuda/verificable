use serde_json::Value;
use std::{fs, path::Path, process::Command};

fn invoke(root: &Path, args: &[&str], expected: i32) -> Value {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    let path = std::env::var_os("PATH").unwrap();
    let search =
        std::iter::once(root.parent().unwrap().to_path_buf()).chain(std::env::split_paths(&path));
    let output = cmd
        .current_dir(root)
        .env("PATH", std::env::join_paths(search).unwrap())
        .args(["verificable", args[0], "--json"])
        .args(&args[1..])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(expected), "{args:?} {output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["exit_code"], expected);
    assert_eq!(report["verified"], false);
    assert_eq!(report["file_verified"], false);
    report
}

#[test]
fn selecting_mutations_is_separate_from_selecting_cargo_tests() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir(&root).unwrap();
    for flags in [
        &["--list", "--lean"][..],
        &["--list", "--compare", "before.json"],
        &["--lib", "--test", "refund"],
        &["--workspace", "--package", "refund"],
        &["--limit", "0"],
        &["--timeout", "0"],
        &["--id", "--lib"],
        &["--file", "src/lib.rs", "--file", "tests/x.rs"],
        &["--write"],
        &["--in-diff", "missing.diff"],
        &[],
    ] {
        let args = [&["mutate"][..], flags].concat();
        let report = invoke(&root, &args, 2);
        assert_eq!(report["status"], "input_error");
        assert_eq!(report["summary"]["attempted"], 0);
        assert!(report["summary"]["score"].is_null());
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn sampling_a_proof_candidate_is_explicit_and_preserves_the_replay_mode() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let source = include_str!("../cases/packet.rs");
    fs::write(root.join("packet.rs"), source).unwrap();
    let file = ["--function", "increment", "packet.rs"];
    let basic = [&["test"][..], &file].concat();
    let sample = [&["test", "--pbt"][..], &file].concat();
    let planned = invoke(root, &basic, 8);
    assert_eq!(planned["targets"][0]["status"], "proof_required");
    for invalid in [
        &["test", "--pbt", "packet.rs"][..],
        &["test", "--pbt", "--function", "increment"],
        &[
            "test",
            "--pbt",
            "--prove",
            "--function",
            "increment",
            "packet.rs",
        ],
    ] {
        assert_eq!(invoke(root, invalid, 2)["status"], "input_error");
    }
    let sampled = invoke(root, &sample, 6);
    let run = &sampled["targets"][0]["methods"][0];
    assert_eq!(run["name"], "pbt");
    assert_eq!(run["inputs"], 255);
    assert_eq!(run["filtered"], 1);
    assert_eq!(run["exhaustive"], true);

    let bad = source.replace("\n    x + 1\n", "\n    1\n");
    fs::write(root.join("packet.rs"), &bad).unwrap();
    let result = invoke(root, &sample, 7);
    let failure = &result["targets"][0]["failure"];
    assert_eq!(failure["kind"], "ensures_violated");
    assert_eq!(failure["reproduced"], true);
    let replay = failure["replay"].as_str().unwrap();
    let args = [&["test", "--pbt", "--replay", replay][..], &file].concat();
    let rerun = invoke(root, &args, 7);
    assert_eq!(rerun["targets"][0]["failure"]["input"], failure["input"]);
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(root)
        .args(&args)
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7));
    assert!(
        String::from_utf8(output.stdout)
            .unwrap()
            .contains("test --pbt --function increment --replay")
    );
    assert_eq!(fs::read_to_string(root.join("packet.rs")).unwrap(), bad);
}

// Only provide an offline listing. Verificable still has to edit the right
// source in each copy, run real Cargo, and identify which tests failed.
#[cfg(unix)]
fn backend(dir: &Path) {
    use std::os::unix::fs::PermissionsExt;
    let rows: Vec<_> = [0, 1].map(|v| {
        let label = format!("replace cap -> u8 with {v}");
        serde_json::json!({
            "name": format!("src/lib.rs:2:5: {label}"),
            "file": "src/lib.rs", "package": "cap-example",
            "function": {
                "function_name": "cap", "return_type": "-> u8",
                "span": {"start": {"line":1,"column":1}, "end": {"line":3,"column":2}}
            },
            "genre": "FnValue", "replacement": v.to_string(),
            "span": {"start": {"line":2,"column":5}, "end": {"line":2,"column":17}},
            "diff": format!("--- src/lib.rs\n+++ {label}\n@@ -1,3 +1,3 @@\n pub fn cap(input: u8) -> u8 {{\n-    input.min(1)\n+    {v} /* ~ changed by cargo-mutants ~ */\n }}\n")
        })
    }).into();
    let script = dir.join("cargo-mutants");
    let body = format!(
        r#"#!/bin/sh
case "$*" in
  "mutants --version") echo 'cargo-mutants 27.1.0' ;;
  "mutants --list --json --no-config") cat <<'LIST'
{}
LIST
  ;;
  *) exit 1 ;;
esac
"#,
        Value::Array(rows)
    );
    fs::write(&script, body).unwrap();
    fs::set_permissions(script, fs::Permissions::from_mode(0o700)).unwrap();
}

#[cfg(unix)]
#[test]
fn generalize_catches_a_survivor_without_changing_the_implementation() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    backend(dir.path());
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='cap-example'\nversion='0.1.0'\nedition.workspace=true\n[workspace.package]\nedition='2021'\n",
    )
    .unwrap();
    let lib = root.join("src/lib.rs");
    let original = include_str!("../README.md")
        .split_once("## Mutation testing")
        .unwrap()
        .1
        .split_once("~~~rust\n")
        .unwrap()
        .1
        .split_once("~~~")
        .unwrap()
        .0;
    fs::write(&lib, original).unwrap();
    let listed = invoke(&root, &["mutate", "--list", "--limit", "1"], 0);
    assert_eq!(listed["summary"]["discovered"], 2);
    assert_eq!(listed["summary"]["selected"], 1);
    assert_eq!(listed["summary"]["outside_selection"], 1);
    assert_eq!(listed["summary"]["attempted"], 0);
    assert!(listed["baseline"].is_null());
    let before = invoke(&root, &["mutate", "--lib"], 7);
    assert_eq!(before["summary"]["score"], 0.5);
    assert_eq!(before["baseline"]["tests"], 1);
    let survivor = before["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["status"] == "missed")
        .unwrap();
    assert!(survivor["name"].as_str().unwrap().ends_with("with 1"));
    let id = survivor["id"].as_str().unwrap();
    fs::write(dir.path().join("before.json"), before.to_string()).unwrap();
    assert_eq!(fs::read_to_string(&lib).unwrap(), original);
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());

    let observed = invoke(&root, &["mutate", "--lib", "--id", id, "--pbt"], 7);
    let pbt = &observed["mutants"][0]["pbt"];
    assert_eq!(pbt["baseline"]["edition"], "2021");
    assert_eq!(pbt["baseline"]["status"], "passed");
    assert_eq!(pbt["changed"]["edition"], "2021");
    assert_eq!(pbt["changed"]["status"], "passed");

    let manifest = root.join("Cargo.toml");
    let package = fs::read_to_string(&manifest).unwrap();
    fs::write(&manifest, format!("{package}[lib]\nedition='2024'\n")).unwrap();
    let mixed = invoke(
        &root,
        &["mutate", "--lib", "--id", id, "--pbt", "--lean"],
        7,
    );
    for observer in ["pbt", "lean"] {
        let evidence = &mixed["mutants"][0][observer];
        assert_eq!(evidence["baseline"]["status"], "unsupported");
        assert!(evidence["changed"].is_null());
    }
    fs::write(manifest, package).unwrap();

    let write = invoke(&root, &["generalize", "--all-tests", "--write"], 0);
    assert_eq!(write["summary"]["applied"], 1);
    let source = fs::read_to_string(&lib).unwrap();
    assert!(source.contains(original.trim()));
    let compare = ["mutate", "--lib", "--compare", "../before.json"];
    let after = invoke(&root, &compare, 0);
    assert_eq!(after["summary"]["score"], 1.0);
    assert_eq!(after["baseline"]["tests"], 2);
    assert_eq!(after["comparison"]["comparable"], 2);
    assert_eq!(after["comparison"]["newly_caught"], serde_json::json!([id]));
    let row = after["mutants"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == id)
        .unwrap();
    assert_eq!(
        row["failed_tests"],
        serde_json::json!(["verificable_generalized_caps_two"])
    );
    assert_eq!(row["before"], "missed");
    assert_eq!(fs::read_to_string(&lib).unwrap(), source);
    let mismatch = invoke(&root, &["mutate", "--compare", "../before.json"], 2);
    assert!(mismatch["error"].as_str().unwrap().contains("scope"));
    for field in ["/mutants/0/status", "/summary/caught", "/exit_code"] {
        let mut invalid = after.clone();
        *invalid.pointer_mut(field).unwrap() = if field.ends_with("status") {
            serde_json::json!("missed")
        } else {
            serde_json::json!(7)
        };
        fs::write(dir.path().join("invalid.json"), invalid.to_string()).unwrap();
        let result = invoke(
            &root,
            &["mutate", "--lib", "--compare", "../invalid.json"],
            2,
        );
        assert!(result["error"].as_str().unwrap().contains("inconsistent"));
        assert!(result["comparison"].is_null());
    }
    let rerun = invoke(&root, &["mutate", "--lib", "--id", id], 0);
    assert_eq!(rerun["summary"]["caught"], 1);
    assert_eq!(rerun["summary"]["selected"], 1);

    fs::write(&lib, original.replace("amount, 1", "amount, 2")).unwrap();
    let failed = invoke(&root, &["mutate", "--lib"], 8);
    assert_eq!(failed["status"], "baseline_failed");
    assert_eq!(
        failed["baseline"]["failed_tests"],
        serde_json::json!(["caps_two"])
    );
    assert_eq!(failed["summary"]["not_run"], 2);
    assert_eq!(failed["summary"]["attempted"], 0);
    assert!(failed["summary"]["score"].is_null());
}

#[cfg(unix)]
#[test]
fn an_empty_diff_selection_requires_a_known_successful_backend_diagnostic() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='empty'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "pub const VALUE: u8 = 1;").unwrap();
    fs::write(dir.path().join("input.diff"), "").unwrap();
    let script = dir.path().join("cargo-mutants");
    let args = ["mutate", "--in-diff", "../input.diff"];
    for (diagnostic, stdout, exit, expected) in [
        (" INFO No mutants to filter", "", 0, 8),
        (" INFO Diff file is empty", "", 0, 8),
        (" INFO Diff changes no Rust source files", "", 0, 8),
        ("", "", 0, 3),
        (" INFO Unexpected message", "", 0, 3),
        (" INFO No mutants to filter", "[", 0, 3),
        (" INFO No mutants to filter", "", 5, 3),
    ] {
        fs::write(&script, format!(
            "#!/bin/sh\nif [ \"$2\" = --version ]; then echo 'cargo-mutants 27.1.0'; exit; fi\necho '{diagnostic}' >&2\nprintf %s '{stdout}'\nexit {exit}\n"
        )).unwrap();
        fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
        let result = invoke(&root, &args, expected);
        assert_eq!(
            result["status"],
            if expected == 8 { "empty" } else { "tool_error" }
        );
        assert!(result["baseline"].is_null());
        assert!(result["summary"]["score"].is_null());
        assert_eq!(result["summary"]["attempted"], 0);
        if expected == 8 {
            assert_eq!(invoke(&root, &["mutate"], 3)["status"], "tool_error");
        }
    }
}
