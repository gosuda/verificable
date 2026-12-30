use super::*;
use serde_json::{Value, json};

fn rows(report: &Value) -> impl Iterator<Item = &Value> {
    report["targets"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|target| target["tests"].as_array().unwrap())
}

fn report(root: &Path, args: &[&str], code: i32) -> Value {
    let output = cli(root)
        .arg("generalize")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    let stdout = String::from_utf8(output.stdout).unwrap();
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(code), "{stdout}\n{stderr}");
    let value: Value = serde_json::from_str(&stdout).expect("one JSON report on stdout");
    assert_eq!(value["command"], "generalize");
    assert_eq!(value["exit_code"], code);
    assert_eq!(value["verified"], false);
    assert_eq!(value["file_verified"], false);
    for test in rows(&value) {
        if matches!(test["action"].as_str(), Some("convert" | "merge")) {
            let digest = test["proposal_sha256"].as_str().unwrap();
            assert_eq!(digest.len(), 64);
            assert!(
                digest
                    .bytes()
                    .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            );
        } else {
            assert!(test.get("proposal_sha256").is_none());
        }
    }
    if code != 0 {
        assert!(!stderr.is_empty());
        assert!(value["error"].as_str().is_some_and(|s| !s.is_empty()));
        assert_eq!(value["changed_files"], json!([]));
        assert_eq!(value["rerun"], json!([]));
        assert_eq!(value["summary"]["applied"], 0);
    }
    value
}

#[test]
fn preview_separates_tests_from_module_holds_and_changes() {
    let dir = package();
    let root = dir.path();
    put(
        root,
        "tests/refund.rs",
        &format!("{REFUND}\n#[test] #[ignore] fn later() {{}}\n"),
    );
    put(root, "tests/other.rs", "mod missing;\n");
    let preview = report(root, &["--test", "refund"], 0);
    assert_eq!(preview["status"], "preview");
    assert_eq!(preview["mode"], "preview");
    assert_eq!(preview["summary"]["discovered"], 4);
    assert_eq!(preview["summary"]["applied"], 0);
    assert_eq!(preview["summary"]["validated_tests"], 0);
    assert_eq!(preview["changed_files"], json!([]));
    assert_eq!(
        preview["summary"]["actions"],
        json!({
            "convert": 1, "suggest": 2, "hold": 1, "unchanged": 0, "merge": 0, "conflict": 0
        })
    );
    assert_eq!(preview["targets"].as_array().unwrap().len(), 1);
    let target = &preview["targets"][0];
    assert_eq!(target["package"], "shop");
    assert_eq!(target["kind"], "test");
    assert_eq!(target["target"], "refund");
    assert_eq!(target["path"], "tests/refund.rs");
    let test = &target["tests"][0];
    assert_eq!(test["function"], "capped");
    assert_eq!(test["action"], "convert");
    assert_eq!(test["path"], "tests/refund.rs");
    assert_eq!(test["line"], 5);
    assert!(
        test["proposal"]
            .as_str()
            .unwrap()
            .contains("verificable_generalized_capped")
    );
    assert!(
        target["tests"][2]["proposal"]
            .as_str()
            .unwrap()
            .contains("dst_test!")
    );
    let all = report(root, &[], 0);
    assert_eq!(all["targets"].as_array().unwrap().len(), 3);
    assert_eq!(all["summary"]["discovered"], 4);
    assert_eq!(all["summary"]["module_holds"], 1);
    let other = all["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["target"] == "other")
        .unwrap();
    assert!(other["exclusions"][0].as_str().unwrap().contains("missing"));
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn preview_distinguishes_fixed_arguments_in_the_generated_test() {
    let source = "use shop::refund;\n#[test] fn constant_arg() { let x = 7u8; assert!(x >= refund(x, 8)); }\n";
    let preview = |source: &str| {
        let dir = package();
        let file = "tests/oracle.rs";
        put(dir.path(), file, source);
        let mut result = report(dir.path(), &["--test", "oracle"], 0);
        assert_eq!(read(dir.path(), file), source);
        assert!(!result.to_string().contains("__verificable_input"));
        let row = &mut result["targets"][0]["tests"][0];
        assert_eq!(row["function"], "constant_arg");
        assert_eq!(row["reason"], "explicit assertion x >= refund(...)");
        let digest = row["proposal_sha256"].take();
        (result, digest)
    };
    let (before, eight) = preview(source);
    let (after, nine) = preview(&source.replace("refund(x, 8)", "refund(x, 9)"));
    assert_eq!(before, after);
    assert_ne!(eight, nine);

    // The fixed example changes, but the generated sibling is identical.
    let same = source.replace("7u8", "6u8").replace('\n', "\r\n");
    assert_eq!(preview(&same).1, eight);
}

#[test]
fn report_counts_only_installed_conversions_and_exact_test_runs() {
    let dir = package();
    let root = dir.path();
    let file = "tests/refund.rs";
    put(root, file, REFUND);
    let preview = report(root, &["--test", "refund"], 0);
    let sibling = &preview["targets"][0]["tests"][0]["proposal_sha256"];
    let write = report(root, &["--all-tests", "--write"], 0);
    let added = rows(&write).find(|row| row["action"] == "convert").unwrap();
    assert_eq!(&added["proposal_sha256"], sibling);
    assert_eq!(write["mode"], "write");
    assert_eq!(write["status"], "updated");
    assert_eq!(write["changed_files"], json!([file]));
    assert_eq!(write["summary"]["applied"], 1);
    assert_eq!(write["summary"]["validated_tests"], 2);
    assert_eq!(
        write["rerun"],
        json!([
            "cargo test -p shop --test refund -- --exact capped verificable_generalized_capped"
        ])
    );
    let replace = report(root, &["--replace", "--all-tests"], 0);
    assert_eq!(replace["mode"], "replace");
    assert_eq!(replace["summary"]["actions"]["merge"], 1);
    assert_eq!(replace["summary"]["applied"], 1);
    assert_eq!(replace["summary"]["validated_tests"], 1);
    let text = read(root, file);
    let combined = rows(&replace)
        .find(|row| row["action"] == "convert")
        .unwrap();
    let merged = rows(&replace).find(|row| row["action"] == "merge").unwrap();
    let digest = combined["proposal_sha256"].as_str().unwrap();
    assert_eq!(merged["proposal_sha256"], digest);
    assert!(text.contains(&format!("replace capped body={digest}\";")));
    let again = report(root, &["--all-tests", "--replace"], 0);
    assert_eq!(again["status"], "no_changes");
    assert_eq!(again["summary"]["applied"], 0);
    assert_eq!(again["summary"]["validated_tests"], 0);
    assert_eq!(read(root, file), text);
}

#[test]
fn usage_conflict_and_validation_errors_keep_one_report_without_success_counts() {
    let dir = package();
    let root = dir.path();
    for args in [&["--write"][..], &["--test", "missing"], &["--json"]] {
        assert_eq!(report(root, args, 2)["status"], "input_error");
    }
    let file = "tests/refund.rs";
    let conflict = format!("{REFUND}\n#[test] fn verificable_generalized_capped() {{}}");
    put(root, file, &conflict);
    let blocked = report(root, &["--all-tests", "--write"], 2);
    assert_eq!(blocked["summary"]["actions"]["conflict"], 1);
    assert_eq!(read(root, file), conflict);
    let bad = REFUND.replace("amount <= paid", "amount == paid");
    put(root, file, &bad);
    let failed = report(root, &["--all-tests", "--write"], 3);
    assert_eq!(failed["status"], "validation_error");
    assert_eq!(failed["summary"]["actions"]["convert"], 1);
    assert_eq!(failed["summary"]["validated_tests"], 0);
    assert_eq!(read(root, file), bad);
}

#[test]
fn same_line_branches_with_different_source_columns_are_not_one_test() {
    let dir = package();
    let root = dir.path();
    let source = "#[cfg(unix)] mod os { #[test] fn run() {} } #[cfg(not(unix))] mod os { #[test] fn run() {} }";
    put(root, "tests/platform.rs", source);
    let output = report(root, &["--test", "platform"], 0);
    let tests = output["targets"][0]["tests"].as_array().unwrap();
    assert_eq!(tests.len(), 2);
    let columns = source.match_indices("run()").map(|(i, _)| i + 1);
    for (test, column) in tests.iter().zip(columns) {
        assert_eq!(test["function"], "os::run");
        assert_eq!(test["line"], 1);
        assert_eq!(test["column"], column);
        assert_eq!(test["action"], "hold");
    }
}
