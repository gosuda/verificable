//! Exercise the actual test and corpus commands on local, synthetic inputs.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use verificable::testing::{Edition, Tester, corpus};

#[path = "corpus/registered.rs"]
mod registered;

const FIXED: &str = include_str!("corpus/fee.rs");
const BROKEN: &str = "pub fn fee(xs: &[u8]) -> u8 { xs[0] }";
const TARGET: &[&str] = &[
    "--dir",
    "regressions",
    "--file",
    "fee.rs",
    "--function",
    "fee",
];

fn cli(root: &Path, args: &[&str], code: i32) -> Value {
    let result = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(root)
        .arg("verificable")
        .args(args)
        .arg("--json")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(code), "{args:?}: {result:?}");
    let report: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(report["exit_code"], code);
    assert_eq!(report["verified"], false);
    report
}

#[test]
fn failure_fix_different_failure_and_later_regression_keep_the_same_case() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let source = root.join("fee.rs");
    let dir = root.join("regressions");
    let save = [&["corpus", "save", "--from", "failure.json"][..], TARGET].concat();
    let run = [&["corpus", "run"][..], TARGET].concat();
    fs::write(&source, BROKEN).unwrap();
    let mut failure = cli(
        root,
        &["test", "--seed", "42", "--function", "fee", "fee.rs"],
        7,
    );
    let bad = &failure["targets"][0]["failure"];
    assert_eq!(bad["input"]["xs"], "[]");
    assert_eq!(bad["replay"], "v1-00");
    assert!(!dir.exists());
    // Extra text and paths in an input report are never executable.
    failure["command"] = json!("touch UNEXPECTED");
    failure["path"] = json!("../UNEXPECTED");
    fs::write(root.join("failure.json"), failure.to_string()).unwrap();
    let saved = cli(root, &save, 0);
    assert_eq!(saved["status"], "saved");
    let id = saved["id"].as_str().unwrap();
    let entry = dir.join(format!("{id}.json"));
    let original = fs::read(&entry).unwrap();
    assert!(!String::from_utf8_lossy(&original).contains("UNEXPECTED"));
    assert_eq!(cli(root, &save, 0)["status"], "duplicate");
    assert_eq!(dir.read_dir().unwrap().count(), 1);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(entry.metadata().unwrap().permissions().mode() & 0o077, 0);
    }
    let check = |code, expected: &str| {
        let result = cli(root, &run, code);
        assert_eq!(result["cases"], json!([{"id":id, "outcome":expected}]));
        assert_eq!(result["replay_mode"], "input_only");
        assert_eq!(fs::read(&entry).unwrap(), original);
    };
    check(7, "same_failure");
    fs::write(&source, FIXED).unwrap();
    check(6, "passed");
    // A successful one-off replay is still incomplete for the full test.
    cli(
        root,
        &["test", "--replay", "v1-00", "--function", "fee", "fee.rs"],
        8,
    );
    fs::write(&source, "pub fn fee(xs: &[u8]) -> u8 { xs[1] }").unwrap();
    check(7, "different_failure");
    let changed = cli(
        root,
        &["test", "--replay", "v1-00", "--function", "fee", "fee.rs"],
        7,
    );
    fs::write(root.join("failure.json"), changed.to_string()).unwrap();
    assert_eq!(cli(root, &save, 0)["status"], "duplicate");
    assert_eq!(fs::read(&entry).unwrap(), original);
    fs::write(
        &source,
        "pub fn fee(xs: &[u8], fallback: u8) -> u8 { fallback }",
    )
    .unwrap();
    check(8, "stale");
    fs::write(&source, BROKEN).unwrap();
    check(7, "same_failure");
    fs::rename(&source, root.join("renamed.rs")).unwrap();
    check(8, "stale");
    assert!(!root.join("UNEXPECTED").exists());
    fs::write(&entry, b"{").unwrap();
    cli(root, &run, 2);
    cli(root, &save, 2);
    assert_eq!(fs::read(entry).unwrap(), b"{");
}

#[test]
fn cargo_checks_every_case_without_drawing_new_arguments() {
    let dir = tempfile::tempdir().unwrap();
    let target = corpus::file("tests/corpus/fee.rs", "fee", Edition::Rust2024);
    assert!(target.check(dir.path()).is_err());
    let source = "pub fn fee(xs: &[u8]) -> u8 { xs[2] }";
    for (token, input) in [("v1-00", "[]"), ("v1-010900", "[9]")] {
        let tester = Tester {
            replay: Some(token.into()),
            ..Tester::default()
        };
        let report = tester.test(source, Some("fee")).unwrap().json();
        assert_eq!(report["exit_code"], 7);
        assert_eq!(report["targets"][0]["failure"]["input"]["xs"], input);
        assert!(
            target
                .save(dir.path(), &report.to_string())
                .unwrap()
                .created
        );
    }
    target.check(dir.path()).unwrap();
    assert_eq!(dir.path().read_dir().unwrap().count(), 2);
    assert!(
        corpus::file("other.rs", "fee", Edition::Rust2024)
            .run(dir.path())
            .is_err()
    );
    assert!(
        corpus::file("tests/corpus/fee.rs", "fee", Edition::Rust2021)
            .run(dir.path())
            .is_err()
    );
    assert!(corpus::scenario("shop", "fee").run(dir.path()).is_err());
}

#[test]
fn a_concrete_call_keeps_its_type_and_current_admission_rules() {
    let project = tempfile::tempdir().unwrap();
    let root = project.path();
    let file = root.join("first.rs");
    let source = "#[hax_lib::requires(xs.len() < 4)] pub fn first<T: Copy + Default>(xs: &[T]) -> T { xs[0] }";
    fs::write(&file, source).unwrap();
    let report = cli(
        root,
        &[
            "test",
            "--function",
            "first::<u8>",
            "--seed",
            "42",
            "--edition",
            "2021",
            "first.rs",
        ],
        7,
    );
    assert!(
        report["targets"][0]["failure"]["replay"]
            .as_str()
            .unwrap()
            .starts_with("g1-")
    );
    let dir = root.join("saved");
    let target = corpus::file("first.rs", "first::<u8>", Edition::Rust2021);
    target.save(&dir, &report.to_string()).unwrap();
    let run = |name, code| {
        cli(
            root,
            &[
                "corpus",
                "run",
                "--file",
                "first.rs",
                "--dir",
                "saved",
                "--function",
                name,
                "--edition",
                "2021",
            ],
            code,
        )
    };
    run("first::<u16>", 2);
    let fixed = source.replace("xs[0]", "xs.first().copied().unwrap_or_default()");
    fs::write(&file, &fixed).unwrap();
    assert_eq!(run("first::<u8>", 6)["cases"][0]["outcome"], "passed");
    fs::write(&file, fixed.replace("xs.len() < 4", "!xs.is_empty()")).unwrap();
    assert_eq!(run("first::<u8>", 8)["cases"][0]["outcome"], "stale");
}

#[test]
fn changed_or_foreign_entries_stop_the_entire_corpus_before_execution() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join("saved");
    let target = corpus::file("fee.rs", "fee", Edition::Rust2024);
    let report = Tester {
        replay: Some("v1-00".into()),
        ..Tester::default()
    }
    .test(BROKEN, Some("fee"))
    .unwrap()
    .json()
    .to_string();
    let saved = target.save(&dir, &report).unwrap();
    let entry = dir.join(format!("{}.json", saved.id));
    let original = fs::read_to_string(&entry).unwrap();
    let body: Value = serde_json::from_str(&original).unwrap();
    for (path, value) in [
        ("/format", json!(2)),
        ("/case/replay", json!("v1-01")),
        ("/case/test/edition", json!("2018")),
        ("/case/test/file", json!("../other.rs")),
        ("/checksum", json!("")),
    ] {
        let mut changed = body.clone();
        *changed.pointer_mut(path).unwrap() = value;
        fs::write(&entry, changed.to_string()).unwrap();
        assert!(matches!(
            target.run(&dir),
            Err(verificable::Error::Input(_))
        ));
        assert!(target.save(&dir, &report).is_err());
    }
    let mut extra_field = body.clone();
    extra_field["case"]["command"] = json!("unexpected");
    fs::write(&entry, extra_field.to_string()).unwrap();
    assert!(matches!(
        target.run(&dir),
        Err(verificable::Error::Input(_))
    ));
    fs::write(&entry, &original).unwrap();
    let extra = dir.join("foreign.json");
    fs::write(&extra, &original).unwrap();
    assert!(matches!(
        target.run(&dir),
        Err(verificable::Error::Input(_))
    ));
    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        let link = project.path().join("link");
        let outside = project.path().join("private");
        fs::create_dir(&outside).unwrap();
        symlink(&outside, &link).unwrap();
        assert!(target.save(&link, &report).is_err());
        assert_eq!(outside.read_dir().unwrap().count(), 0);
        let other = project.path().join("with-link");
        fs::create_dir(&other).unwrap();
        symlink(&entry, other.join(entry.file_name().unwrap())).unwrap();
        assert!(matches!(
            target.run(&other),
            Err(verificable::Error::Input(_))
        ));
    }
}

#[test]
fn a_partial_or_mismatched_recording_never_counts_as_a_pass() {
    let project = tempfile::tempdir().unwrap();
    let dir = project.path().join("cases");
    let target = corpus::file("tests/corpus/fee.rs", "fee", Edition::Rust2024);
    let report = Tester {
        replay: Some("v1-00".into()),
        ..Tester::default()
    }
    .test(BROKEN, Some("fee"))
    .unwrap()
    .json();
    for (key, value) in [
        ("replay", Value::Null),
        ("replay", json!("")),
        ("replay", json!("v1-0")),
        ("replay", json!("v1-00;touch bad")),
        ("replay_available", json!(false)),
        ("replay_truncated", json!(true)),
        ("input_truncated", json!(true)),
        ("details_truncated", json!(true)),
        ("choices_truncated", json!(true)),
        ("input", Value::Null),
        ("method", json!("miri")),
    ] {
        let mut edited = report.clone();
        edited["targets"][0]["failure"][key] = value;
        assert!(target.save(&dir, &edited.to_string()).is_err(), "{key}");
        assert!(!dir.exists());
    }
    let mut ambiguous = report.clone();
    ambiguous["targets"] = json!([report["targets"][0], report["targets"][0]]);
    assert!(target.save(&dir, &ambiguous.to_string()).is_err());
    // Valid choice syntax alone is insufficient. The old one-off decoder
    // fills a missing scalar with zero and ignores unused trailing choices.
    for token in ["v1-", "v1-0001"] {
        let mut edited = report.clone();
        edited["targets"][0]["failure"]["replay"] = json!(token);
        target.save(&dir, &edited.to_string()).unwrap();
    }
    target.save(&dir, &report.to_string()).unwrap();
    let result = target.run(&dir).unwrap();
    assert_eq!(result.exit_code(), 8);
    assert_eq!(result.cases.len(), 3);
    let count = |outcome| result.cases.iter().filter(|r| r.outcome == outcome).count();
    assert_eq!(count(corpus::Outcome::Passed), 1);
    assert_eq!(count(corpus::Outcome::Stale), 2);
    assert!(target.check(&dir).is_err());
}

#[test]
fn corpus_requires_an_explicit_unambiguous_operation_and_target() {
    let project = tempfile::tempdir().unwrap();
    for args in [
        vec!["corpus"],
        vec!["corpus", "run", "--dir", "missing"],
        vec!["corpus", "save", "--from", "report.json"],
        [&["corpus", "run"][..], TARGET].concat(),
        [&["corpus", "run", "--from", "report.json"][..], TARGET].concat(),
        [&["corpus", "run", "--dir", "extra"][..], TARGET].concat(),
        [
            &["corpus", "run", "--package", "shop", "--scenario", "fee"][..],
            TARGET,
        ]
        .concat(),
    ] {
        cli(project.path(), &args, 2);
    }
    assert_eq!(project.path().read_dir().unwrap().count(), 0);
}
