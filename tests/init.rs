use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const PACKAGE: &str = "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n";
const DEV: &str = "[dev-dependencies]\nverificable='0.1'";
const TEST: &str = "tests/verificable.rs";

fn package(extra: &str) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("Cargo.toml"), format!("{PACKAGE}{extra}")).unwrap();
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("src/lib.rs"), "pub fn f(x: u8) -> u8 { x }").unwrap();
    dir
}

fn init(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args(["verificable", "init"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

#[test]
fn only_direct_enabled_dependencies_opt_in() {
    for extra in [
        "# [dependencies]\n# verificable='0.1'",
        "[package.metadata.dependencies]\nverificable='0.1'",
        "[workspace.dependencies]\nverificable='0.1'",
        "[build-dependencies]\nverificable='0.1'",
        "[target.'cfg(unix)'.dependencies]\nverificable='0.1'",
        "[dependencies]\nverificable={version='0.1',optional=true}",
        "[dependencies]\nverificable={package='other',version='0.1'}",
        "[dev-dependencies]\nother={package='verificable',version='0.1'}",
    ] {
        let dir = package(extra);
        let out = init(dir.path(), &[]);
        assert_eq!(out.status.code(), Some(2), "{extra}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("cargo add --dev verificable"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }
}

#[test]
fn init_requires_discovery_and_an_unambiguous_file() {
    for extra in [
        format!("autotests=false\n{DEV}"),
        format!("{DEV}\n[[test]]\nname='verificable'\nharness=false"),
    ] {
        let dir = package(&extra);
        assert!(!init(dir.path(), &[]).status.success());
        assert!(!dir.path().join("tests").exists());
    }
    let dir = package(DEV);
    for args in [
        vec!["--help"],
        vec!["--"],
        vec!["missing.rs"],
        vec!["a.rs", "b.rs"],
        vec!["--version", "src/lib.rs"],
    ] {
        assert_eq!(init(dir.path(), &args).status.code(), Some(2));
    }
    assert!(!dir.path().join("tests").exists());
}

#[test]
fn registers_once_without_replacing_user_edits() {
    for dep in [DEV, "[dependencies.verificable]\nversion='0.1'"] {
        let dir = package(dep);
        let root = dir.path();
        let path = root.join(TEST);
        assert!(init(root, &[]).status.success());
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains("\"src/lib.rs\""));
        assert!(text.contains("verificable::verify(&source)?"));
        assert!(text.contains("replayed"));
        assert!(init(root, &["./src/lib.rs"]).status.success());
        fs::write(root.join("other.rs"), include_str!("../cases/plain.rs")).unwrap();
        assert!(!init(root, &["other.rs"]).status.success());
        assert_eq!(fs::read_to_string(&path).unwrap(), text);
        fs::write(&path, "user test").unwrap();
        assert!(!init(root, &[]).status.success());
        assert_eq!(fs::read_to_string(path).unwrap(), "user test");
    }
}

#[test]
fn registration_preserves_explicit_contracts_after_removal() {
    let dir = package(DEV);
    let root = dir.path();
    let src = root.join("src/lib.rs");
    fs::write(
        &src,
        "#[hax_lib::requires(x < 255)] fn f(x: u8) -> u8 { x + 1 }",
    )
    .unwrap();
    assert!(!init(root, &[]).status.success());
    assert!(!root.join("tests").exists());
    fs::write(&src, include_str!("../cases/packet.rs")).unwrap();
    assert!(init(root, &[]).status.success());
    let test = fs::read_to_string(root.join(TEST)).unwrap();
    assert!(test.contains("verificable::verify_contracts(&source)?"));
    fs::write(&src, include_str!("../cases/plain.rs")).unwrap();
    assert!(!init(root, &[]).status.success());
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), test);
}

#[test]
fn workspace_inheritance_is_explicit_and_local_to_the_member() {
    let root = tempfile::tempdir().unwrap();
    let member = root.path().join("member");
    fs::create_dir_all(member.join("src")).unwrap();
    fs::write(member.join("src/lib.rs"), include_str!("../cases/plain.rs")).unwrap();
    fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=['member']\nresolver='2'\n[workspace.dependencies]\nverificable='0.1'").unwrap();
    fs::write(member.join("Cargo.toml"), PACKAGE).unwrap();
    assert!(!init(&member, &[]).status.success());
    fs::write(
        member.join("Cargo.toml"),
        format!("{PACKAGE}[dev-dependencies]\nverificable.workspace=true"),
    )
    .unwrap();
    let result = init(&member, &[]);
    assert!(result.status.success(), "{result:?}");
    assert!(member.join(TEST).is_file());
    assert!(!root.path().join("tests").exists());
    assert!(!root.path().join("Cargo.lock").exists());
}

#[cfg(unix)]
#[test]
fn paths_are_rust_literals_and_links_are_not_overwritten() {
    use std::os::unix::fs::symlink;
    let dir = package(DEV);
    let root = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let sentinel = outside.path().join("user.rs");
    fs::write(&sentinel, "untouched").unwrap();
    symlink(&sentinel, root.join("outside.rs")).unwrap();
    assert!(!init(root, &["outside.rs"]).status.success());
    symlink(outside.path(), root.join("tests")).unwrap();
    assert!(!init(root, &[]).status.success());
    assert!(!outside.path().join("verificable.rs").exists());
    fs::remove_file(root.join("tests")).unwrap();
    fs::create_dir(root.join("tests")).unwrap();
    symlink(&sentinel, root.join(TEST)).unwrap();
    assert!(!init(root, &[]).status.success());
    assert_eq!(fs::read_to_string(&sentinel).unwrap(), "untouched");
    fs::remove_file(root.join(TEST)).unwrap();
    let file = "-a\"; panic!(\"bad\"); {x}\n.rs";
    fs::write(root.join(file), include_str!("../cases/plain.rs")).unwrap();
    assert!(init(root, &["--", file]).status.success());
    let text = fs::read_to_string(root.join(TEST)).unwrap();
    assert!(text.contains(&format!("let file = {file:?};")));
    syn::parse_file(&text).unwrap();
}
