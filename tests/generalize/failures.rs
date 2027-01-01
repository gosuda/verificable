use super::*;

const GOOD: &str = "#[test] fn upper_bound() { let x = 4; assert!(shop::refund(x, 8) <= x); }\n";
const BAD: &str = "#[test] fn identity() { let n = 7u8; assert_eq!(shop::mirror(n), n); }\n";

#[test]
fn a_failed_property_leaves_every_file_alone_even_if_an_earlier_target_passed() {
    let dir = package();
    let root = dir.path();
    let defective = format!(
        "{}\npub fn mirror(n: u8) -> u8 {{ if n == 137 {{ 136 }} else {{ n }} }}\n",
        read(root, "src/lib.rs")
    );
    put(root, "src/lib.rs", &defective);
    put(root, "tests/first.rs", GOOD);
    put(root, "tests/last.rs", BAD);
    let baseline = cargo(root, &["--test", "last"], 0);
    assert!(baseline.contains("1 passed"), "{baseline}");
    let lock = read(root, "Cargo.lock");
    for mode in ["--write", "--replace"] {
        let output = generalize(root, &["--all-tests", mode], 3);
        assert!(output.contains("seed=0 input=(137,)"), "{output}");
        assert_eq!(read(root, "tests/first.rs"), GOOD);
        assert_eq!(read(root, "tests/last.rs"), BAD);
        assert_eq!(read(root, "Cargo.lock"), lock);
        assert_eq!(read(root, "src/lib.rs"), defective);
    }
}

#[test]
fn compilation_or_fixed_regression_failure_never_installs_an_edit() {
    let dir = package();
    let root = dir.path();
    let source = REFUND.replace("assert_eq!(amount, 10)", "assert_eq!(amount, 9)");
    put(root, "tests/refund.rs", &source);
    let error = generalize(root, &["--all-tests", "--replace"], 3);
    assert!(error.contains("right: 9"), "{error}");
    assert_eq!(read(root, "tests/refund.rs"), source);
    put(
        root,
        "build.rs",
        "compile_error!(\"intentional build failure\");\n",
    );
    let error = generalize(root, &["--all-tests", "--write"], 3);
    assert!(error.contains("intentional build failure"), "{error}");
    assert_eq!(read(root, "tests/refund.rs"), source);
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
}

#[test]
fn a_name_collision_or_edited_generated_test_cannot_be_overwritten() {
    let dir = package();
    let root = dir.path();
    let file = "tests/capped.rs";
    let collision = format!("{GOOD}fn verificable_generalized_upper_bound() {{ /* mine */ }}\n");
    put(root, file, &collision);
    put(root, "tests/other.rs", GOOD);
    for mode in ["--write", "--replace"] {
        let output = generalize(root, &[mode, "--all-tests"], 2);
        assert!(output.contains("conflict"), "{output}");
        assert_eq!(read(root, file), collision);
        assert_eq!(read(root, "tests/other.rs"), GOOD);
    }
    put(root, file, GOOD);
    generalize(root, &["--all-tests", "--write"], 0);
    let other = read(root, "tests/other.rs");
    let edited = read(root, file).replace("seed=0", "user changed this");
    put(root, file, &edited);
    for mode in ["--replace", "--write"] {
        let output = generalize(root, &["--all-tests", mode], 2);
        assert!(output.contains("edited"), "{output}");
        assert!(
            !output
                .lines()
                .any(|line| line.contains("capped.rs:") && line.contains("action=merge")),
            "{output}"
        );
        assert_eq!(read(root, file), edited);
        assert_eq!(read(root, "tests/other.rs"), other);
    }
}

#[test]
fn read_only_file_blocks_the_entire_batch() {
    let dir = package();
    let root = dir.path();
    put(root, "tests/a.rs", GOOD);
    put(root, "tests/z.rs", GOOD);
    let file = root.join("tests/z.rs");
    let previous = fs::metadata(&file).unwrap().permissions();
    let mut read_only = previous.clone();
    read_only.set_readonly(true);
    fs::set_permissions(&file, read_only).unwrap();
    let error = generalize(root, &["--all-tests", "--replace"], 3);
    fs::set_permissions(&file, previous).unwrap();
    assert!(error.contains("read-only"), "{error}");
    assert_eq!(read(root, "tests/a.rs"), GOOD);
    assert_eq!(read(root, "tests/z.rs"), GOOD);
    assert_eq!(fs::read_dir(root.join("tests")).unwrap().count(), 2);
}

#[cfg(unix)]
#[test]
fn symlinks_and_paths_outside_the_package_are_not_editable() {
    let dir = package();
    let root = dir.path();
    let external = tempdir().unwrap();
    put(external.path(), "fixture.rs", GOOD);
    let path = external.path().join("fixture.rs");
    put(
        root,
        "tests/other.rs",
        &format!("#[path = {path:?}] mod outside;\n"),
    );
    fs::create_dir_all(root.join("cases")).unwrap();
    put(root, "cases/original.rs", GOOD);
    std::os::unix::fs::symlink(root.join("cases/original.rs"), root.join("tests/link.rs")).unwrap();
    let output = generalize(root, &["--replace", "--all-tests"], 0);
    assert!(
        output.contains("outside this package") && output.contains("symbolic link"),
        "{output}"
    );
    assert_eq!(read(root, "cases/original.rs"), GOOD);
    assert_eq!(fs::read_to_string(path).unwrap(), GOOD);
    assert!(root.join("tests/link.rs").is_symlink());
}

#[cfg(unix)]
#[test]
fn invalid_requests_never_invoke_cargo_and_exit_zero_is_not_execution_evidence() {
    use std::os::unix::fs::PermissionsExt;
    let dir = package();
    let root = dir.path();
    put(root, "tests/check.rs", GOOD);
    put(
        root,
        "mock-cargo",
        r#"#!/bin/sh
test -z "$UNRELATED_INPUT$RUSTFLAGS$HTTPS_PROXY" || exit 19
test "$CARGO_NET_OFFLINE" = true || exit 20
echo "$1" >> "${0%/*}/log"
if [ "$1" = metadata ]; then exec cargo "$@"; fi
echo 'running 0 tests'
echo 'test result: ok. 0 passed; 0 failed'
"#,
    );
    let mock = root.join("mock-cargo");
    fs::set_permissions(&mock, fs::Permissions::from_mode(0o700)).unwrap();
    let run = |args: &[&str], status| {
        result(
            cli(root)
                .arg("generalize")
                .args(args)
                .env("CARGO", &mock)
                .env("UNRELATED_INPUT", "omit")
                .env("HTTPS_PROXY", "http://localhost:1")
                .env("RUSTFLAGS", "--blocked")
                .output()
                .unwrap(),
            status,
        )
    };
    for args in [
        &["--write"][..],
        &["--test", "check", "--replace"],
        &["--write", "--replace", "--all-tests"],
        &["--all-tests", "--test", "check"],
    ] {
        run(args, 2);
        assert!(!root.join("log").exists());
    }
    let error = run(&["--all-tests", "--replace"], 3);
    assert!(error.contains("missing a passing test"), "{error}");
    assert_eq!(read(root, "log"), "metadata\ntest\n");
    assert_eq!(read(root, "tests/check.rs"), GOOD);
}

#[test]
fn changed_build_inputs_in_the_validation_copy_prevent_installation() {
    let dir = package();
    let root = dir.path();
    let manifest = read(root, "Cargo.toml");
    put(root, "tests/cap.rs", GOOD);
    put(
        root,
        "build.rs",
        r#"fn main() {
    use std::io::Write;
    std::fs::OpenOptions::new().append(true).open("Cargo.toml").unwrap()
        .write_all(b"\n# changed while validating\n").unwrap();
}"#,
    );
    let error = generalize(root, &["--all-tests", "--write"], 3);
    assert!(
        error.contains("Cargo.toml") && error.contains("changed during generalization"),
        "{error}"
    );
    assert_eq!(read(root, "Cargo.toml"), manifest);
    assert_eq!(read(root, "tests/cap.rs"), GOOD);
    assert!(!root.join("Cargo.lock").exists());

    // The unchanged validation copy must pass the same path and byte checks.
    fs::remove_file(root.join("build.rs")).unwrap();
    generalize(root, &["--all-tests", "--write"], 0);
    let installed = read(root, "tests/cap.rs");
    assert!(installed.contains(GOOD.trim()));
    assert_eq!(
        installed
            .matches("fn verificable_generalized_upper_bound")
            .count(),
        1
    );
    assert_eq!(read(root, "Cargo.toml"), manifest);
}

#[test]
fn edits_made_in_the_original_project_during_validation_survive() {
    let dir = package();
    let root = dir.path();
    put(root, "tests/cap.rs", GOOD);
    put(root, "tests/sibling.rs", GOOD);
    put(
        root,
        "build.rs",
        r#"fn main() {
    let test = std::env::var_os("ORIGINAL_TEST").unwrap();
    std::fs::write(test, "// concurrent edit\n").unwrap();
}"#,
    );
    let error = result(
        cli(root)
            .args(["generalize", "--all-tests", "--replace"])
            .env("VERIFICABLE_TEST_ENV", "ORIGINAL_TEST")
            .env("ORIGINAL_TEST", root.join("tests/sibling.rs"))
            .output()
            .unwrap(),
        3,
    );
    assert!(error.contains("changed during generalization"), "{error}");
    assert_eq!(read(root, "tests/sibling.rs"), "// concurrent edit\n");
    assert_eq!(read(root, "tests/cap.rs"), GOOD);
}
