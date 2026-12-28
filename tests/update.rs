use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const TEST: &str = "tests/verificable.rs";
const FILE: &str = "checks/packet example.rs";
const SOURCE: &str = "#[hax_lib::requires(x < 255)]\n#[hax_lib::ensures(|r| r > x)]\n\
                      pub fn bump(x: u8) -> u8 { x + 1 }";
const PACKAGE: &str = "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n\
                       autotests=false\n[dev-dependencies]\nverificable='=0.1.2'\n";

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(root).arg("verificable");
    cmd
}

fn registered(source: &str, selector: &[&str]) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("src")).unwrap();
    fs::create_dir(root.join("checks")).unwrap();
    fs::write(root.join("Cargo.toml"), PACKAGE).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(root.join(FILE), source).unwrap();
    let out = cli(root)
        .arg("init")
        .args(selector)
        .arg(FILE)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    dir
}

fn backups(root: &Path) -> Vec<PathBuf> {
    fs::read_dir(root.join("tests"))
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "bak"))
        .collect()
}

fn apply(root: &Path) -> Output {
    cli(root)
        .args(["update-reduced", "--apply"])
        .output()
        .unwrap()
}

fn success(out: Output) -> String {
    assert!(out.status.success(), "{out:?}");
    String::from_utf8(out.stdout).unwrap()
}

#[test]
fn only_a_single_apply_flag_can_authorize_an_update() {
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let test = fs::read(root.join(TEST)).unwrap();
    fs::write(root.join(FILE), SOURCE.replace("x < 255", "x < 240")).unwrap();
    for args in [
        &["--json"][..],
        &["--apply", "--apply"],
        &["--apply", FILE],
        &["--apply", "--help"],
        &["--", "--apply"],
        &["--verbose"],
        &[FILE],
    ] {
        let out = cli(root).arg("update-reduced").args(args).output().unwrap();
        assert_eq!(out.status.code(), Some(2), "{args:?}: {out:?}");
        assert_eq!(fs::read(root.join(TEST)).unwrap(), test);
        assert!(backups(root).is_empty());
    }
}

#[test]
fn preview_reads_only_and_apply_keeps_each_previous_registration() {
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let original = fs::read(root.join(TEST)).unwrap();
    let manifest = fs::read(root.join("Cargo.toml")).unwrap();
    let edited = SOURCE
        .replace("x < 255", "x < 100")
        .replace("r > x", "true");
    fs::write(root.join(FILE), &edited).unwrap();
    let log = success(
        cli(root)
            .arg("update-reduced")
            .env("CARGO", root.join("no-cargo"))
            .output()
            .unwrap(),
    );
    for word in [
        FILE, "bump", "requires", "x < 255", "x < 100", "ensures", "r > x", "true", "--apply",
        "No proof",
    ] {
        assert!(log.contains(word), "{log}");
    }
    assert!(!log.contains("x + 1"));
    assert_eq!(fs::read(root.join(TEST)).unwrap(), original);
    assert!(backups(root).is_empty());
    assert!(!root.join("Cargo.lock").exists());
    let output = success(apply(root));
    assert!(output.contains("cargo test") && output.contains("No proof"));
    let updated = fs::read(root.join(TEST)).unwrap();
    assert_ne!(updated, original);
    let first = backups(root);
    assert_eq!(first.len(), 1);
    assert_eq!(fs::read(&first[0]).unwrap(), original);
    assert!(success(apply(root)).contains("No registration changes"));
    fs::write(root.join(FILE), edited.replace("x + 1", "x")).unwrap();
    assert!(success(apply(root)).contains("No registration changes"));
    assert_eq!(backups(root), first);
    fs::write(root.join(FILE), SOURCE).unwrap();
    success(apply(root));
    assert_eq!(fs::read(root.join(TEST)).unwrap(), original);
    let files = backups(root);
    assert_eq!(files.len(), 2);
    assert!(files.iter().any(|p| fs::read(p).unwrap() == updated));
    assert_eq!(fs::read(&first[0]).unwrap(), original);
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), SOURCE);
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn missing_postcondition_warns_before_rejection_for_both_selectors() {
    let source = "#[hax_lib::requires(x != 0)]\n#[hax_lib::ensures(|r| r == x)]\n\
                  pub fn value(x: u8) -> u8 { x }";
    let edited = source.replace("#[hax_lib::ensures(|r| r == x)]\n", "");
    for selector in [&[][..], &["--function", "value"]] {
        let dir = registered(source, selector);
        let root = dir.path();
        let original = fs::read(root.join(TEST)).unwrap();
        let manifest = fs::read(root.join("Cargo.toml")).unwrap();
        fs::write(root.join(FILE), &edited).unwrap();
        for flags in [&[][..], &["--apply"]] {
            let out = cli(root)
                .arg("update-reduced")
                .args(flags)
                .output()
                .unwrap();
            assert_eq!(out.status.code(), Some(2), "{out:?}");
            let preview = String::from_utf8(out.stdout).unwrap();
            assert!(
                preview.contains("value: removed or no longer supported"),
                "{preview}"
            );
            let errors = String::from_utf8(out.stderr).unwrap();
            assert!(
                errors.contains(&format!("warning: {FILE:?}: value: ensures changed")),
                "{errors}"
            );
            assert!(errors.contains("unsupported explicit contract"), "{errors}");
            assert_eq!(fs::read(root.join(TEST)).unwrap(), original);
            assert_eq!(fs::read(root.join(FILE)).unwrap(), edited.as_bytes());
            assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), manifest);
            assert!(!root.join("Cargo.lock").exists());
            assert!(backups(root).is_empty());
        }
    }
}

#[test]
fn only_missing_targets_with_changed_headers_get_warnings() {
    let lost = SOURCE.replace("bump", "lost");
    let gone = SOURCE.replace("bump", "gone");
    let unsupported = SOURCE.replace("bump", "unsupported");
    let source = format!("{SOURCE}\n{lost}\n{gone}\n{unsupported}");
    let dir = registered(&source, &[]);
    let root = dir.path();
    let edited = format!(
        "{}\n{}\n{}",
        SOURCE.replace("r > x", "r >= x"),
        lost.replace("#[hax_lib::ensures(|r| r > x)]", ""),
        unsupported.replace("x + 1", "loop {}")
    );
    fs::write(root.join(FILE), edited).unwrap();
    let out = cli(root).arg("update-reduced").output().unwrap();
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let preview = String::from_utf8(out.stdout).unwrap();
    assert!(
        preview.contains(r#"bump ensures: "|r| r > x" -> "|r| r >= x""#),
        "{preview}"
    );
    for name in ["lost", "gone", "unsupported"] {
        assert!(
            preview.contains(&format!("{name}: removed or no longer supported")),
            "{preview}"
        );
    }
    let errors = String::from_utf8(out.stderr).unwrap();
    assert_eq!(errors.matches("warning:").count(), 2, "{errors}");
    assert!(errors.contains("lost: ensures changed"), "{errors}");
    assert!(
        errors.contains("gone: requires and ensures changed"),
        "{errors}"
    );
}

#[test]
fn refuses_lost_targets_new_blockers_and_panic_freedom_downgrades() {
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let original = fs::read(root.join(TEST)).unwrap();
    for changed in [
        SOURCE.replace("bump", "other"),
        SOURCE.replace("x < 255", "false"),
        SOURCE.replace("x < 255", "x * 2 == 7"),
        SOURCE.replace("#[hax_lib::ensures(|r| r > x)]", ""),
        SOURCE.lines().last().unwrap().into(),
        format!("{SOURCE}\nfn unrelated(_: &str) {{}}"),
        "syntax error".into(),
    ] {
        fs::write(root.join(FILE), &changed).unwrap();
        let out = apply(root);
        assert!(!out.status.success(), "{changed}\n{out:?}");
        if changed.contains("x * 2") {
            assert!(String::from_utf8_lossy(&out.stderr).contains("precondition=unknown"));
        }
        assert_eq!(fs::read(root.join(TEST)).unwrap(), original);
        assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), changed);
        assert!(backups(root).is_empty());
    }
    fs::write(
        root.join(FILE),
        SOURCE.replacen("#[hax_lib::requires(x < 255)]", "", 1),
    )
    .unwrap();
    let log = success(apply(root));
    assert!(
        log.contains("requires") && log.contains("<absent>"),
        "{log}"
    );
    assert!(success(apply(root)).contains("No registration changes"));
}

#[test]
fn accepts_explicit_posts_and_additional_targets_but_never_loses_one() {
    let plain = SOURCE.lines().last().unwrap();
    let dir = registered(plain, &[]);
    let root = dir.path();
    let original = fs::read(root.join(TEST)).unwrap();
    fs::write(root.join(FILE), SOURCE).unwrap();
    assert!(!apply(root).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), original);

    let first = SOURCE.split_once('\n').unwrap().1;
    let second = first.replace("bump", "another");
    fs::write(root.join(FILE), format!("{first}\n{second}")).unwrap();
    let log = success(apply(root));
    assert!(
        log.contains("new target") && log.contains("ensures"),
        "{log}"
    );
    let new = fs::read(root.join(TEST)).unwrap();
    fs::write(root.join(FILE), format!("{second}\n{first}")).unwrap();
    assert!(success(apply(root)).contains("No registration changes"));
    fs::write(root.join(FILE), first).unwrap();
    assert!(!apply(root).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), new);
    assert_eq!(backups(root).len(), 1);
}

#[test]
fn keeps_the_selector_and_rejects_extra_production_exclusions() {
    let account = include_str!("../cases/account.rs");
    let dir = registered(account, &["--function", "Account::set"]);
    let root = dir.path();
    let edited = account.replacen(" && future(self).id == self.id", "", 1);
    fs::write(root.join(FILE), &edited).unwrap();
    let log = success(apply(root));
    assert!(
        log.contains("Account::set") && log.contains("future(self).id"),
        "{log}"
    );
    let new = fs::read_to_string(root.join(TEST)).unwrap();
    assert!(new.contains("Some(\"Account::set\")") && !new.contains("Account::balance"));
    fs::write(root.join(FILE), format!("{edited}\nfn other(_: &str) {{}}")).unwrap();
    assert!(success(apply(root)).contains("No registration changes"));
    fs::write(root.join(FILE), edited.replace("fn set", "fn store")).unwrap();
    assert!(!apply(root).status.success());
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), new);

    let mixed = format!("{SOURCE}\nfn parse(_: &str) {{}}");
    let dir = registered(&mixed, &[]);
    let root = dir.path();
    let prior = fs::read(root.join(TEST)).unwrap();
    fs::write(root.join(FILE), format!("{mixed}\nfn hidden(_: &str) {{}}")).unwrap();
    assert!(!apply(root).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), prior);
    fs::write(root.join(FILE), SOURCE).unwrap();
    assert!(success(apply(root)).contains("partial -> file"));
}

#[test]
fn refuses_legacy_custom_and_partly_edited_tests_and_changed_dependencies() {
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let generated = fs::read_to_string(root.join(TEST)).unwrap();
    fs::write(root.join(FILE), SOURCE.replace("x < 255", "x < 120")).unwrap();
    let deep = format!("{}true{}", "(".repeat(8192), ")".repeat(8192));
    for text in [
        "#[test] fn custom() {}".into(),
        generated.lines().skip(2).collect::<Vec<_>>().join("\n"),
        format!("{generated}\n#[test] fn extra() {{}}"),
        generated.replace("r > x", "r >= x"),
        generated.replace(FILE, "src/lib.rs"),
        format!("{generated}\nconst BAD: bool = {deep};"),
        generated.replace("r > x", &deep),
    ] {
        fs::write(root.join(TEST), &text).unwrap();
        let result = apply(root);
        assert_eq!(result.status.code(), Some(2), "{result:?}");
        assert!(String::from_utf8_lossy(&result.stderr).contains("cargo verificable init"));
        assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), text);
        assert!(backups(root).is_empty());
    }
    fs::write(root.join(TEST), &generated).unwrap();
    fs::write(root.join("Cargo.toml"), PACKAGE.replace("0.1.2", "0.1.1")).unwrap();
    assert!(!apply(root).status.success());
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), generated);
    assert!(backups(root).is_empty());
}

#[cfg(unix)]
#[test]
fn rejects_links_and_restores_the_test_if_confirmation_fails() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let original = fs::read(root.join(TEST)).unwrap();
    let edited = SOURCE.replace("x < 255", "x < 101");
    fs::write(root.join(FILE), &edited).unwrap();
    fs::rename(root.join(TEST), root.join("old.rs")).unwrap();
    symlink("../old.rs", root.join(TEST)).unwrap();
    assert!(!apply(root).status.success());
    assert!(root.join(TEST).is_symlink());
    fs::remove_file(root.join(TEST)).unwrap();
    fs::rename(root.join("old.rs"), root.join(TEST)).unwrap();
    fs::hard_link(root.join(TEST), root.join("copy.rs")).unwrap();
    assert!(!apply(root).status.success());
    fs::remove_file(root.join("copy.rs")).unwrap();
    fs::rename(root.join("tests"), root.join("temp-tests")).unwrap();
    symlink("temp-tests", root.join("tests")).unwrap();
    assert!(!apply(root).status.success());
    fs::remove_file(root.join("tests")).unwrap();
    fs::rename(root.join("temp-tests"), root.join("tests")).unwrap();
    fs::rename(root.join(FILE), root.join("other.rs")).unwrap();
    symlink("../other.rs", root.join(FILE)).unwrap();
    assert!(!apply(root).status.success());
    assert!(root.join(FILE).is_symlink());
    fs::remove_file(root.join(FILE)).unwrap();
    fs::rename(root.join("other.rs"), root.join(FILE)).unwrap();

    let cargo = root.join("cargo-check");
    fs::write(
        &cargo,
        r#"#!/bin/sh
if grep -q 'x < 101' tests/verificable.rs; then
    echo "confirmation failed" >&2
    exit 1
fi
exec "$REAL_CARGO" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    let out = cli(root)
        .args(["update-reduced", "--apply"])
        .env("CARGO", &cargo)
        .env("REAL_CARGO", env!("CARGO"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("confirmation failed"),
        "{out:?}"
    );
    assert_eq!(fs::read(root.join(TEST)).unwrap(), original);
    assert!(backups(root).is_empty());
    assert_eq!(fs::read_to_string(root.join(FILE)).unwrap(), edited);
}

#[cfg(unix)]
#[test]
fn an_edit_during_confirmation_survives_and_the_original_is_backed_up() {
    use std::os::unix::fs::PermissionsExt;
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let old = fs::read(root.join(TEST)).unwrap();
    fs::write(root.join(FILE), SOURCE.replace("x < 255", "x < 110")).unwrap();
    let cargo = root.join("cargo-check");
    fs::write(
        &cargo,
        r#"#!/bin/sh
if grep -q 'x < 110' tests/verificable.rs; then
    printf 'manual edit' > tests/verificable.rs
fi
exec "$REAL_CARGO" "$@"
"#,
    )
    .unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
    let out = cli(root)
        .args(["update-reduced", "--apply"])
        .env("CARGO", &cargo)
        .env("REAL_CARGO", env!("CARGO"))
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), "manual edit");
    assert_eq!(fs::read(&backups(root)[0]).unwrap(), old);
    assert!(
        String::from_utf8_lossy(&out.stderr).contains(".bak"),
        "{out:?}"
    );
}

#[test]
fn uniform_crlf_checkout_preserves_the_registered_file_and_exact_backup() {
    let dir = registered(SOURCE, &[]);
    let root = dir.path();
    let path = root.join(TEST);
    let original = fs::read_to_string(&path).unwrap().replace('\n', "\r\n");
    fs::write(&path, &original).unwrap();
    success(cli(root).args(["init", FILE]).output().unwrap());
    assert!(success(apply(root)).contains("No registration changes"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    assert!(backups(root).is_empty());

    fs::write(root.join(FILE), SOURCE.replace("r > x", "x < r")).unwrap();
    let diff = success(cli(root).arg("update-reduced").output().unwrap());
    assert!(diff.contains("bump ensures:"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    success(apply(root));
    let files = backups(root);
    assert_eq!(files.len(), 1);
    assert_eq!(fs::read_to_string(&files[0]).unwrap(), original);
    let updated = fs::read_to_string(&path).unwrap();
    assert!(updated.contains("x < r"));
    assert!(updated.ends_with("\r\n") && !updated.replace("\r\n", "").contains('\n'));
    assert!(success(apply(root)).contains("No registration changes"));

    for edited in [
        updated.replacen("\r\n", "\n", 1),
        updated.replace("x < r", "x <= r"),
    ] {
        fs::write(&path, &edited).unwrap();
        assert_eq!(apply(root).status.code(), Some(2));
        assert_eq!(fs::read_to_string(&path).unwrap(), edited);
        assert_eq!(backups(root), files);
    }
}
