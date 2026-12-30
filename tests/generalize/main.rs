//! Run conversions only in disposable packages, using Cargo and its test harness.
mod analysis;
mod bytes;
mod discovery;
mod failures;
mod properties;
mod registration;
mod report;
mod resolution;
mod sharing;

use std::{
    fs,
    path::Path,
    process::{Command, Output},
};
use tempfile::{TempDir, tempdir};

fn put(root: &Path, file: &str, source: &str) {
    let path = root.join(file);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, source).unwrap();
}

fn read(root: &Path, file: &str) -> String {
    fs::read_to_string(root.join(file)).unwrap()
}

fn package() -> TempDir {
    let dir = tempdir().unwrap();
    put(
        dir.path(),
        "Cargo.toml",
        "[package]\nname='shop'\nversion='0.1.0'\nedition='2021'\n",
    );
    put(
        dir.path(),
        "src/lib.rs",
        "pub fn refund(paid: u8, requested: u8) -> u8 { paid.min(requested) }\n",
    );
    dir
}

fn add_hax(root: &Path) {
    let manifest = read(root, "Cargo.toml");
    put(
        root,
        "Cargo.toml",
        &format!("{manifest}\n[dependencies]\nhax-lib='=0.5.1'\n"),
    );
}

fn cli(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    command
        .current_dir(root)
        .env("CARGO_TARGET_DIR", root.join("target"))
        .arg("verificable");
    command
}

fn result(output: Output, status: i32) -> String {
    let text = String::from_utf8_lossy(&[output.stdout, output.stderr].concat()).into_owned();
    assert_eq!(output.status.code(), Some(status), "{text}");
    text
}

fn generalize(root: &Path, args: &[&str], status: i32) -> String {
    result(
        cli(root).arg("generalize").args(args).output().unwrap(),
        status,
    )
}

fn cargo(root: &Path, args: &[&str], status: i32) -> String {
    result(
        Command::new(env!("CARGO"))
            .current_dir(root)
            .env("CARGO_TARGET_DIR", root.join("target"))
            .args(["test", "--offline", "--color", "never"])
            .args(args)
            .output()
            .unwrap(),
        status,
    )
}

#[test]
fn options_are_checked_before_cargo_or_writes() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let invalid: &[&[&str]] = &[
        &["--write"],
        &["--replace"],
        &["--test", "refund", "--write"],
        &["--replace", "--test", "refund"],
        &["--write", "--replace"],
        &["--all-tests", "--write", "--replace"],
        &["--replace", "--write", "--all-tests"],
        &["--test", "refund", "--all-tests"],
        &["--all-tests", "--test", "refund", "--write"],
        &["--replace", "--all-tests", "--test", "refund"],
        &["--test"],
        &["--test", "--write"],
        &["--test", ""],
        &["--all-tests", "--all-tests"],
        &["--test", "a", "--test", "b"],
        &["--write", "--write", "--all-tests"],
        &["--all-tests", "--replace", "--replace"],
        &["--help", "--write"],
        &["refund"],
    ];
    for args in invalid {
        let out = cli(root)
            .arg("generalize")
            .args(*args)
            .env("CARGO", root.join("no-such-cargo"))
            .output()
            .unwrap();
        assert!(out.stdout.is_empty(), "{args:?}");
        let error = result(out, 2);
        assert!(
            error.contains("usage: cargo verificable generalize"),
            "{args:?} {error}"
        );
        assert!(!error.contains("metadata"), "{error}");
    }
    assert_eq!(fs::read_dir(root).unwrap().count(), 0);
}

#[test]
fn help_describes_the_two_mutations_and_the_preview() {
    let dir = tempdir().unwrap();
    for args in [
        &["--help"][..],
        &["generalize", "--help"],
        &["generalize", "-h"],
    ] {
        let help = result(cli(dir.path()).args(args).output().unwrap(), 0);
        for text in [
            "generalize",
            "--test NAME",
            "--all-tests",
            "--all-tests --write",
            "--all-tests --replace",
            "preview",
            "regression",
        ] {
            assert!(help.contains(text), "{text} missing from {help}");
        }
    }
}

const REFUND: &str = r#"use shop::refund;

// The customer asked for more than they paid.
#[test]
fn capped() {
    let paid = 10u8;
    let requested = 12u8;
    let amount = refund(paid, requested);
    assert_eq!(amount, 10);
    assert!(amount <= paid);
}

#[test]
fn example_only() {
    assert_eq!(refund(7, 9), 7);
}

#[test]
fn threaded() {
    std::thread::spawn(|| 1).join().unwrap();
}
"#;

#[test]
fn default_and_all_preview_every_test_and_test_selects_a_cargo_target() {
    let dir = package();
    let root = dir.path();
    put(root, "tests/refund.rs", REFUND);
    put(root, "tests/other.rs", "#[test] fn refund() { panic!() }");
    put(root, "tests/stray/unused.rs", "#[test] fn unreachable() {}");
    put(
        root,
        "build.rs",
        "compile_error!(\"preview compiled the package\");",
    );
    let all = generalize(root, &[], 0);
    assert_eq!(all, generalize(root, &["--all-tests"], 0));
    let filtered = generalize(root, &["--test", "refund"], 0);
    for output in [&all, &filtered] {
        let output = output.replace('\\', "/");
        for term in [
            "preview",
            "package=shop",
            "target=refund",
            "kind=test path=tests/refund.rs",
            "function=capped",
            "tests/refund.rs:5",
            "action=convert",
            "proposal=",
            "reason=",
            "function=example_only",
            "action=suggest",
            "function=threaded",
            "dst_test!",
        ] {
            assert!(output.contains(term), "{term}: {output}");
        }
        assert!(!output.contains("unreachable"), "{output}");
    }
    assert!(all.contains("target=other"));
    assert!(!filtered.contains("target=other"));
    assert!(!filtered.contains("function=refund"));
    assert!(generalize(root, &["--test", "missing"], 2).contains("missing"));
    assert_eq!(read(root, "tests/refund.rs"), REFUND);
    assert!(!root.join("target").exists());
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn write_then_replace_preserves_regression_and_filters_and_is_repeatable() {
    let dir = package();
    let root = dir.path();
    let path = "tests/refund.rs";
    put(root, path, REFUND);
    let original = read(root, "src/lib.rs");
    let manifest = read(root, "Cargo.toml");
    let report = generalize(root, &["--write", "--all-tests"], 0);
    assert!(
        report.contains(
            "cargo test -p shop --test refund -- --exact capped verificable_generalized_capped"
        ),
        "{report}"
    );
    let written = read(root, path);
    assert!(
        written.contains(
            REFUND
                .split_once("#[test]\nfn example_only")
                .unwrap()
                .0
                .trim()
        )
    );
    assert_eq!(
        written.matches("fn verificable_generalized_capped").count(),
        1
    );
    let list = cargo(root, &["--test", "refund", "--", "--list"], 0);
    assert!(
        list.contains("verificable_generalized_capped: test"),
        "{list}"
    );
    assert!(list.lines().any(|s| s == "capped: test"), "{list}");
    let lock = read(root, "Cargo.lock");
    for args in [&[][..], &["--all-tests", "--write"]] {
        let unchanged = generalize(root, args, 0);
        assert!(
            unchanged.lines().any(
                |line| line.contains("function=verificable_generalized_capped ")
                    && line.contains("action=unchanged proposal=keep")
            ),
            "{unchanged}"
        );
        assert_eq!(read(root, path), written);
    }
    let report = generalize(root, &["--all-tests", "--replace"], 0);
    let mut sibling = report
        .lines()
        .filter(|line| line.contains("function=verificable_generalized_capped "));
    assert!(
        sibling
            .next()
            .is_some_and(|line| line.contains("action=merge proposal=merge into capped ")),
        "{report}"
    );
    assert_eq!(sibling.next(), None, "{report}");
    assert!(
        report.lines().any(|line| line.contains("function=capped ")
            && line.contains("action=convert proposal=replace capped ")),
        "{report}"
    );
    let replaced = read(root, path);
    assert_ne!(written, replaced);
    assert!(!replaced.contains("fn verificable_generalized_capped"));
    assert!(replaced.contains("fn capped()"));
    assert!(replaced.contains("let paid = 10u8;"));
    assert!(replaced.contains("assert_eq!(amount, 10);"));
    assert!(replaced.contains("assert!(amount <= paid);"));
    assert!(replaced.ends_with(REFUND.split_once("fn example_only").unwrap().1));
    let list = cargo(root, &["--locked", "--test", "refund", "--", "--list"], 0);
    assert!(list.lines().any(|line| line == "capped: test"), "{list}");
    assert!(
        !list.contains("verificable_generalized_capped: test"),
        "{list}"
    );
    for mode in ["--replace", "--write"] {
        let unchanged = generalize(root, &[mode, "--all-tests"], 0);
        assert!(
            unchanged.contains("No changes needed") && !unchanged.contains("action=merge"),
            "{unchanged}"
        );
        assert_eq!(read(root, path), replaced);
    }
    assert_eq!(read(root, "Cargo.lock"), lock);
    assert_eq!(read(root, "src/lib.rs"), original);
    assert_eq!(read(root, "Cargo.toml"), manifest);
    cargo(root, &[], 0);
    let filtered = &["--test", "refund", "--", "--exact", "capped"];
    assert!(cargo(root, filtered, 0).contains("1 passed"));

    // Satisfies the cap for every input, contradicts the fixed assertion.
    put(
        root,
        "src/lib.rs",
        "pub fn refund(_: u8, _: u8) -> u8 { 0 }",
    );
    let failure = cargo(root, filtered, 101);
    assert!(failure.contains("right: 10"), "{failure}");
    // The fixed assertion passes. Generated values expose the defect.
    put(
        root,
        "src/lib.rs",
        "pub fn refund(paid: u8, requested: u8) -> u8 { if paid == 0 { 1 } else { paid.min(requested) } }",
    );
    let failure = cargo(root, filtered, 101);
    assert!(failure.contains("input=(0, 0)"), "{failure}");
    assert!(cargo(root, filtered, 101).contains("input=(0, 0)"));
}

#[test]
fn a_matching_sibling_before_its_example_is_reported_as_merged() {
    let dir = package();
    let root = dir.path();
    let file = "tests/limit.rs";
    let example = "#[test] fn bound() { let n = 2; assert!(shop::refund(n, 1) <= n); }";
    put(root, file, example);
    generalize(root, &["--all-tests", "--write"], 0);
    let written = read(root, file);
    let sibling = written.strip_prefix(example).unwrap().trim();
    put(root, file, &format!("{sibling}\n\n{example}"));
    let report = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(
        report.lines().any(
            |line| line.contains("function=verificable_generalized_bound ")
                && line.contains("action=merge proposal=merge into bound ")
        ),
        "{report}"
    );
    assert!(!read(root, file).contains("fn verificable_generalized_bound"));
}
