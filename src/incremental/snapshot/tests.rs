use super::workspace;
use std::{fs, path::Path, time::UNIX_EPOCH};

const PACKAGE: &str = "[package]\nname='app'\nversion='0.1.0'\nedition='2024'\n";
const LOCK: &str = "version = 4\n[[package]]\nname='app'\nversion='0.1.0'\n";
const LIB: &str = "#[hax_lib::requires(n < 10)] pub fn inc(n:u8) -> u8 { n + 1 }";

fn put(root: &Path, name: &str, bytes: impl AsRef<[u8]>) {
    let path = root.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, bytes).unwrap();
}

fn project(root: &Path, extra: &str) {
    put(root, "Cargo.toml", format!("{PACKAGE}{extra}"));
    put(root, "Cargo.lock", LOCK);
    put(root, "src/lib.rs", LIB);
}

fn digest(root: &Path) -> [u8; 32] {
    workspace(root).expect("cacheable project")
}

fn stale(path: &Path) {
    fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(UNIX_EPOCH)
        .unwrap();
}

#[test]
fn fresh_pristine_copies_ignore_location_order_timestamps_and_outputs() {
    let original = tempfile::tempdir().unwrap();
    project(original.path(), "[workspace]\n");
    put(original.path(), "tests/seed", [0, 255]);
    let expected = digest(original.path());
    for i in 0..8 {
        let copy = tempfile::tempdir().unwrap();
        let root = copy.path().join("new sandbox/pristine");
        put(&root, "tests/seed", [0, 255]);
        project(&root, "[workspace]\n");
        stale(&root.join("src/lib.rs"));
        put(&root, "target/debug/out", [i]);
        put(&root, ".git/HEAD", [i]);
        assert_eq!(digest(&root), expected);
    }
}

#[test]
fn registered_checkout_paths_matter_only_when_the_program_reads_them() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    let digest =
        |dir: &tempfile::TempDir| super::registered_workspace(&dir.path().join("app")).unwrap();
    for dir in [&a, &b] {
        let root = dir.path();
        project(
            &root.join("app"),
            "[dependencies]\nhelper={path='../helper'}\n",
        );
        put(root, "helper/Cargo.toml", PACKAGE.replace("app", "helper"));
        put(root, "helper/src/lib.rs", LIB);
        for file in [
            "helper/tests/unused.rs",
            "helper/examples/unused/example.rs",
            "helper/benches/unused.rs",
        ] {
            put(
                root,
                file,
                r#"const ROOT: &str = env!("CARGO_MANIFEST_DIR");"#,
            );
        }
        put(root, "helper/examples/ordinary/shared.rs", LIB);
        put(
            root,
            "helper/examples/ordinary/main.rs",
            r#"include!("../unused/example.rs");"#,
        );
    }
    assert_eq!(digest(&a), digest(&b));
    for dir in [&a, &b] {
        put(
            dir.path(),
            "helper/src/lib.rs",
            r#"#[path="../examples/ordinary/shared.rs"] mod shared;"#,
        );
    }
    assert_eq!(digest(&a), digest(&b));
    for (path, source) in [
        (
            "helper/src/lib.rs",
            r#"#[path="../examples/ordinary/main.rs"] mod entry;"#,
        ),
        (
            "helper/src/lib.rs",
            r#"include!("../examples/unused/example.rs");"#,
        ),
        (
            "helper/src/lib.rs",
            r#"#[path="../tests/unused.rs"] mod shared;"#,
        ),
        (
            "app/tests/verificable_dst.rs",
            r#"const HERE: &str = env!("CARGO_MANIFEST_DIR");"#,
        ),
        (
            "helper/src/lib.rs",
            r#"pub const FILE: Option<&str> = option_env!("CARGO_MANIFEST_PATH");"#,
        ),
    ] {
        for dir in [&a, &b] {
            put(dir.path(), path, source);
        }
        assert_ne!(digest(&a), digest(&b), "{path}");
        for dir in [&a, &b] {
            put(dir.path(), path, LIB);
        }
        assert_eq!(digest(&a), digest(&b));
    }
    for dir in [&a, &b] {
        put(
            dir.path(),
            "helper/Cargo.toml",
            format!(
                "{}[lib]\npath='benches/unused.rs'\n",
                PACKAGE.replace("app", "helper")
            ),
        );
    }
    assert_ne!(digest(&a), digest(&b));
}

#[test]
fn same_size_backdated_inputs_still_invalidate() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root, "[workspace]\n");
    put(root, ".gitignore", "/fixtures\n*.tmp\n");
    for (name, contents) in [
        ("src/lib.rs", LIB),
        ("Cargo.toml", PACKAGE),
        ("Cargo.lock", LOCK),
        ("build.rs", "fn main(){ let _ = 1; }"),
        (".cargo/config.toml", "[build]\njobs=1"),
        ("tests/original.rs", "#[test] fn t1() {}"),
        ("tests/verificable.rs", "#[test] fn verify_1() {}"),
        ("tests/generated.rs", "#[test] fn case_1() {}"),
        ("fixtures/.ignored.tmp", "1"),
        ("src/target/mod.rs", "fn t1() {}"),
    ] {
        put(root, name, contents);
        let before = digest(root);
        put(root, name, contents.replacen('1', "2", 1));
        stale(&root.join(name));
        assert_ne!(digest(root), before, "{name}");
    }
}

#[test]
fn path_type_and_contents_are_framed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root, "[workspace]\n");
    let before = digest(root);
    put(root, "a", "bc");
    let a = digest(root);
    fs::remove_file(root.join("a")).unwrap();
    put(root, "ab", "c");
    assert_ne!(digest(root), a);
    put(root, "ab", "");
    let file = digest(root);
    fs::remove_file(root.join("ab")).unwrap();
    fs::create_dir(root.join("ab")).unwrap();
    assert_ne!(digest(root), file);
    assert_ne!(digest(root), before);
}

#[test]
fn members_inherited_dependencies_and_external_transitive_paths() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("app");
    let manifest =
        "[workspace]\nmembers=['crates/*']\n[workspace.dependencies]\na={path='crates/a'}";
    let target = "[package]\nname='b'\n[target.'cfg(unix)'.build-dependencies]\nc={path='../c'}";
    project(
        &root.join("crates/local"),
        "[dev-dependencies]\na.workspace=true",
    );
    for (file, text) in [
        ("app/Cargo.toml", manifest),
        ("app/Cargo.lock", LOCK),
        (
            "app/crates/a/Cargo.toml",
            "[package]\nname='a'\n[dependencies]\nb={path='../../../b'}",
        ),
        ("app/crates/a/src/lib.rs", ""),
        ("b/Cargo.toml", target),
        ("b/src/lib.rs", ""),
        ("c/Cargo.toml", "[package]\nname='c'"),
        ("c/src/lib.rs", "pub const N:u8=1;"),
    ] {
        put(temp.path(), file, text);
    }
    let before = digest(&root);
    for name in ["app/crates/local", "app/crates/a", "b", "c"] {
        let path = temp.path().join(name).join("Cargo.toml");
        let original = fs::read(&path).unwrap();
        fs::write(&path, [original.as_slice(), b"\n"].concat()).unwrap();
        stale(&path);
        assert_ne!(digest(&root), before, "{name}");
        fs::write(path, original).unwrap();
    }
    put(temp.path(), "c/src/lib.rs", "pub const N:u8=2;");
    stale(&temp.path().join("c/src/lib.rs"));
    assert_ne!(digest(&root), before);
}

#[test]
fn member_globs_require_a_literal_directory_below_the_workspace() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().join("app");
    put(&root, "crates/alpha/Cargo.toml", "[package]\nname='alpha'");
    put(&root, "crates/alpha/src/lib.rs", LIB);
    put(&root, "target/alpha/Cargo.toml", "[package]\nname='output'");
    put(&root, ".git/alpha/Cargo.toml", "[package]\nname='hidden'");
    put(temp.path(), "alpha/Cargo.toml", "[package]\nname='outside'");
    project(
        &root,
        "[workspace]\nmembers=['crates/*']\ndefault-members=['crates/al*']",
    );
    digest(&root);
    for member in [
        "*",
        "a*",
        "./a*",
        "../a*",
        "crates/../a*",
        "target/a*",
        ".git/a*",
        "missing/a*",
        "crates/**",
        "crates/a*b*",
        "crates/?*",
        "crates/[ab]*",
        "crates/.*",
        "crates/..*",
    ] {
        project(&root, &format!("[workspace]\nmembers=['{member}']"));
        assert_eq!(workspace(&root), None, "{member}");
    }
    let absolute = temp.path().join("a*");
    project(&root, &format!("[workspace]\nmembers=[{absolute:?}]"));
    assert_eq!(workspace(&root), None);
    #[cfg(unix)]
    {
        project(&root, "[workspace]\nmembers=['crates/a*']");
        digest(&root);
        std::os::unix::fs::symlink(temp.path().join("alpha"), root.join("crates/alias")).unwrap();
        assert_eq!(workspace(&root), None);
    }
}

#[test]
fn absolute_dev_dependency_is_hashed_in_each_copy() {
    let dir = tempfile::tempdir().unwrap();
    let dep = dir.path().join("local library");
    put(&dep, "Cargo.toml", "[package]\nname='dep'\n[workspace]\n");
    put(&dep, "src/lib.rs", "");
    let manifest = format!("[workspace]\n[dev-dependencies]\ndep={{path={dep:?}}}");
    let copy = |name| {
        let root = dir.path().join(name);
        project(&root, &manifest);
        digest(&root)
    };
    let first = copy("one");
    put(&dep, "target/debug/library", [0, 1]);
    assert_eq!(copy("two"), first);
    put(&dep, "fixture", [0, 1]);
    assert_ne!(copy("three"), first);
}

#[test]
fn incomplete_ambiguous_and_uncovered_inputs_disable_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    project(&root, "[workspace]\n");
    fs::remove_file(root.join("Cargo.lock")).unwrap();
    assert_eq!(workspace(&root), None);
    put(&root, "Cargo.lock", LOCK);
    put(&root, "dep/Cargo.toml", "[package]\nname='dep'");
    put(&root, "target/dep/Cargo.toml", "[package]\nname='dep'");
    put(dir.path(), "dep/Cargo.toml", "[package]\nname='dep'");
    put(dir.path(), "other.rs", "");
    digest(&root);
    for extra in [
        "invalid",
        "workspace='..'",
        "build='../other.rs'",
        "readme='../other.rs'",
        "license-file='../other.rs'",
        "[lib]\npath='../other.rs'",
        "[[test]]\nname='outside'\npath='../other.rs'",
        "[workspace]\nmembers=['../dep']",
        "[workspace]\nmembers=['target/dep']",
        "[dependencies]\ndep={path='missing'}",
        "[dependencies]\ndep={path='target/dep'}",
        "[dependencies]\ndep={path='target/../dep'}",
        "[patch.crates-io]\ndep={path='target/dep'}",
        "[dependencies]\nalias={package='dep',path='../dep'}",
    ] {
        project(&root, extra);
        assert_eq!(workspace(&root), None, "{extra}");
    }
    project(&root, "[dependencies]\ndep={path='../dep'}");
    for inherited in [
        "workspace='..'",
        "edition.workspace=true",
        "[dependencies]\nx.workspace=true",
    ] {
        put(
            dir.path(),
            "dep/Cargo.toml",
            format!("[package]\nname='dep'\n{inherited}"),
        );
        assert_eq!(workspace(&root), None, "{inherited}");
    }
}

#[test]
fn inherited_cargo_inputs_must_fit_the_snapshot() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("member");
    project(&root, "");
    put(dir.path(), "Cargo.toml", "[workspace]\nmembers=['member']");
    assert_eq!(workspace(&root), None);
    project(&root, "[workspace]\n");
    digest(&root);
    put(
        dir.path(),
        ".cargo/config.toml",
        "[build]\nrustflags=['--cfg', 'parent']",
    );
    assert_eq!(workspace(&root), None);
    fs::remove_file(dir.path().join(".cargo/config.toml")).unwrap();
    for config in [
        "paths=['../other']",
        "include='extra.toml'",
        "[source.dev]\ndirectory='../other'",
    ] {
        put(&root, ".cargo/config.toml", config);
        assert_eq!(workspace(&root), None);
    }
}

#[test]
fn explicit_rust_inputs_cannot_escape_or_use_excluded_outputs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("app");
    project(&root, "[workspace]\n");
    put(dir.path(), "outside.rs", "");
    put(&root, "target/generated.rs", "");
    put(&root, "fixtures/input", [0, 1]);
    put(
        &root,
        "src/lib.rs",
        r#"const I:&[u8]=include_bytes!("../fixtures/input");"#,
    );
    digest(&root);
    for source in [
        r#"include!("../../outside.rs");"#,
        r#"const I:&str = include_str!("../target/generated.rs");"#,
        r#"#[path = "../../outside.rs"] mod outside;"#,
        r#"#[cfg_attr(unix, path = "../../outside.rs")] mod outside;"#,
        r#"r#include_str /* comment */ !("../.git/HEAD");"#,
        r#"include_bytes!(env!("INPUT"));"#,
    ] {
        put(&root, "src/lib.rs", source);
        assert_eq!(workspace(&root), None, "{source}");
    }
}

#[test]
fn literal_environment_reads_accept_one_trailing_comma_and_decline_ambiguous_tails() {
    let a = tempfile::tempdir().unwrap();
    let b = tempfile::tempdir().unwrap();
    for root in [a.path(), b.path()] {
        project(root, "[workspace]\n");
    }
    for read in [
        r#"std::env::var("CARGO_MANIFEST_DIR",)"#,
        r#"std::env::r#var_os /* flag */ (r"CARGO_MANIFEST_PATH",)"#,
        r#"std::env::var_os(&"CARGO_MANIFEST_DIR",)"#,
    ] {
        for root in [a.path(), b.path()] {
            put(root, "src/lib.rs", format!("fn f() {{ let _ = {read}; }}"));
        }
        assert_eq!(digest(a.path()), digest(b.path()));
        assert_ne!(
            super::registered_workspace(a.path()).unwrap(),
            super::registered_workspace(b.path()).unwrap(),
            "{read}"
        );
    }
    for read in [
        r#"std::env::var("STRICT ".trim())"#,
        r#"std::env::var_os("STRICT", "EXTRA")"#,
        r#"std::env::var("BAD=KEY",)"#,
        r#"std::env::var(("STRICT"),)"#,
        r#"std::env::var_os::<&str>("STRICT",)"#,
        r#"(std::env::var)("STRICT",)"#,
        r#"((std::env::var_os))("STRICT",)"#,
    ] {
        put(
            a.path(),
            "src/lib.rs",
            format!("fn f() {{ let _ = {read}; }}"),
        );
        assert_eq!(workspace(a.path()), None, "{read}");
    }
    put(
        a.path(),
        "src/lib.rs",
        "fn f(var:&str) { let _ = std::env::var_os(var); }",
    );
    digest(a.path());
}

#[test]
fn large_files_and_deep_trees_disable_reuse() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    project(root, "[workspace]\n");
    let large = root.join("large");
    fs::File::create(&large)
        .unwrap()
        .set_len(super::MAX_FILE + 1)
        .unwrap();
    assert_eq!(workspace(root), None);
    fs::remove_file(large).unwrap();
    fs::create_dir_all(root.join("d/".repeat(super::MAX_DEPTH + 1))).unwrap();
    assert_eq!(workspace(root), None);
}

#[cfg(unix)]
#[test]
fn executable_bits_matter_and_aliases_and_sockets_are_refused() {
    use std::os::unix::{
        fs::{PermissionsExt, symlink},
        net::UnixListener,
    };
    // A nested mutation run can put TMPDIR beyond the Unix socket path limit.
    let dir = tempfile::tempdir_in("/tmp").unwrap();
    let root = dir.path().join("app");
    project(&root, "[workspace]\n");
    let script = root.join("script");
    fs::write(&script, "run").unwrap();
    let before = digest(&root);
    fs::set_permissions(&script, fs::Permissions::from_mode(0o700)).unwrap();
    assert_ne!(digest(&root), before);
    let alias = dir.path().join("link");
    symlink(&root, &alias).unwrap();
    assert_eq!(workspace(&alias.join("")), None);
    put(&root, "dep/Cargo.toml", "[package]\nname='dep'");
    project(&root, "[dependencies]\ndep={path='../link/dep'}");
    assert_eq!(workspace(&root), None);
    project(&root, "[workspace]\n");
    digest(&root);
    let input = root.join("input");
    symlink(&script, &input).unwrap();
    assert_eq!(workspace(&root), None);
    fs::remove_file(&input).unwrap();
    fs::hard_link(&script, &input).unwrap();
    assert_eq!(workspace(&root), None);
    fs::remove_file(&input).unwrap();
    let _socket = UnixListener::bind(input).unwrap();
    assert_eq!(workspace(&root), None);
}
