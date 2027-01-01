use std::{
    fs,
    path::Path,
    process::{Command, Output},
};

const PACKAGE: &str = "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n";
const DEV: &str = "[dev-dependencies]\nverificable='0.1.2'";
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

fn update(root: &Path, apply: bool) -> Output {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    command.current_dir(root).arg("update-reduced");
    if apply {
        command.arg("--apply");
    } else {
        // The saved test alone determines the template in a preview.
        command.env("CARGO", root.join("no-cargo"));
    }
    command.output().unwrap()
}

const HOST: &str = "[package]\nname='verificable'\nversion='0.1.2'\nedition='2024'\n\
                    repository='https://github.com/gosuda/verificable'\n";

fn host_package(manifest: &str) -> tempfile::TempDir {
    let dir = package("");
    let root = dir.path();
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::create_dir(root.join("src/bin")).unwrap();
    fs::write(root.join("src/bin/cargo-verificable.rs"), "fn main() {}").unwrap();
    fs::write(root.join("src/other.rs"), "fn main() {}").unwrap();
    fs::create_dir(root.join("cases")).unwrap();
    fs::write(
        root.join("cases/packet.rs"),
        include_str!("../cases/packet.rs"),
    )
    .unwrap();
    dir
}

#[test]
fn the_verificable_package_can_register_and_update_its_own_test() {
    let dir = host_package(HOST);
    let root = dir.path();
    let file = "cases/packet.rs";
    let result = init(root, &[file]);
    assert!(result.status.success(), "{result:?}");
    let original = fs::read(root.join(TEST)).unwrap();
    assert!(init(root, &[file]).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), original);

    let changed = include_str!("../cases/packet.rs").replace("x < 255", "x <= 254");
    fs::write(root.join(file), &changed).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args(["verificable", "update-reduced", "--apply"])
        .current_dir(root)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert!(
        fs::read_to_string(root.join(TEST))
            .unwrap()
            .contains("x <= 254")
    );
    assert_eq!(fs::read_to_string(root.join("Cargo.toml")).unwrap(), HOST);
    assert!(!root.join("Cargo.lock").exists());
    fs::write(root.join(TEST), "user test").unwrap();
    assert_eq!(init(root, &[file]).status.code(), Some(2));
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), "user test");
}

#[test]
fn the_self_library_does_not_count_as_an_explicit_test() {
    let manifest = HOST.replace("0.1.2", "0.1.3") + "autotests=false\n";
    let dir = host_package(&manifest);
    let root = dir.path();
    for _ in 0..2 {
        let out = init(root, &["cases/packet.rs"]);
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            format!("{manifest}\n[[test]]\nname = \"verificable\"\npath = \"{TEST}\"\n")
        );
    }
}

#[test]
fn the_local_proof_platform_test_cannot_replace_an_external_registration() {
    let host = host_package(HOST);
    let app = package(DEV);
    for dir in [&host, &app] {
        assert!(init(dir.path(), &["src/lib.rs"]).status.success());
    }
    let generated = |dir: &tempfile::TempDir| fs::read_to_string(dir.path().join(TEST)).unwrap();
    let ours = generated(&host);
    let normal = generated(&app);
    assert!(ours.contains("fn registration_requires_wsl()"));
    assert!(ours.contains("#[cfg_attr(not(windows), test)]"));
    assert!(!normal.contains("registration_requires_wsl"));
    assert!(normal.contains("#[test]\nfn verify_source()"));

    for (dir, other) in [(&app, &ours), (&host, &normal)] {
        let root = dir.path();
        fs::write(root.join(TEST), other).unwrap();
        fs::write(root.join("src/lib.rs"), "pub fn f(x: u8) -> u8  { x }").unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["update-reduced", "--apply"])
            .current_dir(root)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("expected an unedited"));
        assert_eq!(generated(dir), *other);
        assert_eq!(fs::read_dir(root.join("tests")).unwrap().count(), 1);
    }
}

#[test]
fn the_self_dependency_exception_requires_both_standard_cargo_targets() {
    for manifest in [
        HOST.replace("name='verificable'", "name='consumer'") + "[lib]\nname='verificable'",
        HOST.replace("0.1.2", "0.1.1"),
        HOST.replace("0.1.2", "0.1.2-rc.1"),
        HOST.replace("gosuda", "another"),
        format!("{HOST}autobins=false"),
        format!("{HOST}[lib]\nname='other'"),
        format!("{HOST}[lib]\npath='src/other.rs'"),
        format!("{HOST}autobins=false\n[[bin]]\nname='cargo-verificable'\npath='src/other.rs'"),
        format!("{HOST}[[test]]\nname='verificable'\npath='src/other.rs'"),
        format!("{HOST}[[test]]\nname='verificable'\npath='{TEST}'\nharness=false"),
    ] {
        let dir = host_package(&manifest);
        let root = dir.path();
        let out = init(root, &["cases/packet.rs"]);
        assert_eq!(out.status.code(), Some(2), "{manifest}: {out:?}");
        assert!(!root.join("tests").exists());
        assert!(!root.join("Cargo.lock").exists());
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            manifest
        );
    }
}

#[test]
fn only_direct_enabled_dependencies_opt_in() {
    for extra in [
        "# [dependencies]\n# verificable='0.1.2'",
        "[package.metadata.dependencies]\nverificable='0.1.2'",
        "[workspace.dependencies]\nverificable='0.1.2'",
        "[build-dependencies]\nverificable='0.1.2'",
        "[target.'cfg(unix)'.dependencies]\nverificable='0.1.2'",
        "[dependencies]\nverificable={version='0.1',optional=true}",
        "[dependencies]\nverificable={package='other',version='0.1'}",
        "[dev-dependencies]\nother={package='verificable',version='0.1'}",
    ] {
        let dir = package(&format!("autotests=false\n{extra}"));
        let out = init(dir.path(), &[]);
        assert_eq!(out.status.code(), Some(2), "{extra}");
        assert!(String::from_utf8_lossy(&out.stderr).contains("cargo add --dev verificable"));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
        assert_eq!(
            fs::read_to_string(dir.path().join("Cargo.toml")).unwrap(),
            format!("{PACKAGE}autotests=false\n{extra}")
        );
    }
}

#[test]
fn init_requires_an_unambiguous_file() {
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
fn edition_lookup_preserves_manifest_and_cargo_diagnostics() {
    for (dependency, reason) in [
        ("", "expected a direct, non-optional dependency"),
        (DEV, "cannot run cargo metadata"),
    ] {
        let dir = package(dependency);
        let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .arg("init")
            .env("CARGO", dir.path().join("no-cargo"))
            .current_dir(dir.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "{out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{out:?}"
        );
        assert!(!dir.path().join("tests").exists());
    }
}

#[test]
fn registers_once_without_replacing_user_edits() {
    for dep in [DEV, "[dependencies.verificable]\nversion='0.1.2'"] {
        let dir = package(dep);
        let root = dir.path();
        let path = root.join(TEST);
        assert!(init(root, &[]).status.success());
        let text = fs::read_to_string(&path).unwrap();
        // The 0.2 and 0.3 registration body, including whitespace.
        assert_eq!(
            text.lines().nth(1),
            Some("// Content checksum: 890cf7026e753c5c")
        );
        assert!(text.contains("#[rustfmt::skip]\n#[test]\nfn verify_source()"));
        assert!(text.contains("\"src/lib.rs\""));
        assert!(text.contains("verificable::verify_pinned_scope("));
        assert!(text.contains("&source, None, expected, Scope::File, conditional"));
        assert!(text.contains("let conditional: &[&str] = &[];"));
        assert!(text.contains("(\"f\", Mode::PanicFreedom)"));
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
fn modern_proof_registrations_account_separately_for_fresh_and_reused_theorems() {
    let modern = DEV.replace("0.1.2", "0.6.0");
    for edition in ["2024", "2021"] {
        let dir = package(&modern);
        let root = dir.path();
        fs::write(
            root.join("Cargo.toml"),
            format!("{}{modern}", PACKAGE.replace("2024", edition)),
        )
        .unwrap();
        assert!(init(root, &[]).status.success());
        let original = fs::read_to_string(root.join(TEST)).unwrap();
        assert!(original.contains("counts.replayed_now, counts.reused_theorems"));
        assert!(original.contains("reused {reused} theorem(s)"));
        assert!(init(root, &[]).status.success());
        assert!(update(root, true).status.success());
        assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), original);
        fs::write(
            root.join(TEST),
            original.replace("counts.replayed_now", "0"),
        )
        .unwrap();
        assert!(!update(root, true).status.success());
    }
    // A dependency upgrade alone never rewrites a reviewed test.
    let dir = package(DEV);
    let root = dir.path();
    assert!(init(root, &[]).status.success());
    let original = fs::read(root.join(TEST)).unwrap();
    fs::write(root.join("Cargo.toml"), format!("{PACKAGE}{modern}")).unwrap();
    assert!(init(root, &[]).status.success());
    assert!(update(root, true).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), original);
}

#[test]
fn proof_registration_uses_the_inherited_member_edition_and_keeps_it_on_update() {
    let dir = package("");
    let root = dir.path();
    let workspace = root.join("Cargo.toml");
    let manifest = format!(
        "{PACKAGE}[workspace]\nmembers=['member']\n[workspace.package]\nedition='2021'\n\
         [workspace.dependencies]\nverificable='=0.4.0'\n"
    );
    fs::write(&workspace, &manifest).unwrap();
    let member = root.join("member");
    fs::create_dir_all(member.join("src")).unwrap();
    fs::write(
        member.join("Cargo.toml"),
        "[package]\nname='member'\nversion='0.1.0'\nedition.workspace=true\nautotests=false\n\
         [dev-dependencies]\nverificable.workspace=true\n",
    )
    .unwrap();
    let src = member.join("src/lib.rs");
    let packet = include_str!("../cases/packet.rs");
    fs::write(&src, packet).unwrap();
    let args = ["--function", "increment"];
    let out = init(&member, &args);
    assert!(out.status.success(), "{out:?}");
    let path = member.join(TEST);
    let original = fs::read_to_string(&path).unwrap();
    assert!(original.contains("Edition::of_package("));
    assert!(original.contains("Verifier::default().verify_pinned_scope_in_edition("));
    assert!(original.contains(
        r#"&source, Some("increment"), expected, Scope::Function, conditional, edition,"#
    ));
    assert!(!original.contains("valid_length"));
    let original = original.replace('\n', "\r\n");
    fs::write(&path, &original).unwrap();
    assert!(init(&member, &args).status.success());
    fs::write(&src, packet.replace("x < 255", "x <= 254")).unwrap();
    let out = update(&member, false);
    assert!(out.status.success(), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stdout).contains("increment requires:"));
    fs::write(&workspace, manifest.replace("0.4.0", "0.3.1")).unwrap();
    let out = update(&member, true);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("0.4.0 or newer"));
    assert_eq!(fs::read_to_string(&path).unwrap(), original);
    fs::write(&workspace, &manifest).unwrap();
    let out = update(&member, true);
    assert!(out.status.success(), "{out:?}");
    let updated = fs::read_to_string(&path).unwrap();
    assert!(updated.contains("x <= 254"));
    assert!(updated.contains("verify_pinned_scope_in_edition("));
    assert!(!updated.replace("\r\n", "").contains('\n'));
    assert!(init(&member, &args).status.success());
    assert!(
        String::from_utf8_lossy(&update(&member, true).stdout).contains("No registration changes")
    );
    let backups: Vec<_> = fs::read_dir(member.join("tests"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "bak"))
        .collect();
    assert_eq!(backups.len(), 1);
    assert_eq!(fs::read_to_string(&backups[0]).unwrap(), original);
    assert!(!root.join("tests").exists());
    assert!(!root.join("Cargo.lock").exists());

    let edited = updated.replace(
        "conditional, edition,",
        "conditional, verificable::testing::Edition::Rust2024,",
    );
    fs::write(&path, &edited).unwrap();
    assert_eq!(update(&member, true).status.code(), Some(2));
    assert_eq!(fs::read_to_string(path).unwrap(), edited);
}

#[test]
fn proof_registration_requires_one_supported_edition_and_the_api_it_calls() {
    for (settings, version, reason) in [
        (
            "edition='2018'",
            "0.4.0",
            "Rust 2018 is supported for tests only",
        ),
        (
            "edition='2021'\n[lib]\nedition='2024'",
            "0.4.0",
            "its targets use 2021 and 2024",
        ),
        (
            "edition='2024'\n[lib]\nedition='2021'",
            "0.4.0",
            "its targets use 2021 and 2024",
        ),
        ("edition='2021'", "0.3.1", "0.4.0 or newer"),
        ("edition='2021'", "0.4.0-rc.1", "0.4.0 or newer"),
    ] {
        let dir = package("");
        let root = dir.path();
        let manifest = format!(
            "{}[dev-dependencies]\nverificable='={version}'\n",
            PACKAGE.replace("edition='2024'", settings)
        );
        fs::write(root.join("Cargo.toml"), &manifest).unwrap();
        let out = init(root, &[]);
        assert_eq!(out.status.code(), Some(2), "{settings}: {out:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{out:?}"
        );
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            manifest
        );
        assert!(!root.join("tests").exists());
        assert!(!root.join("Cargo.lock").exists());
    }
}

#[test]
fn an_older_registration_in_a_rust_2021_package_needs_reviewed_reregistration() {
    // Before 0.4 the same template was emitted for both editions.
    let dir = package("[dev-dependencies]\nverificable='=0.3.1'");
    let root = dir.path();
    assert!(init(root, &[]).status.success());
    let saved = fs::read(root.join(TEST)).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!(
            "{}[dev-dependencies]\nverificable='=0.4.0'",
            PACKAGE.replace("2024", "2021")
        ),
    )
    .unwrap();
    let out = init(root, &[]);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    let diagnostic = String::from_utf8_lossy(&out.stderr);
    assert!(
        diagnostic.contains("2021") && diagnostic.contains("cargo verificable init"),
        "{diagnostic}"
    );
    assert!(update(root, false).status.success());
    assert!(update(root, true).status.success());
    assert_eq!(fs::read(root.join(TEST)).unwrap(), saved);
    fs::write(root.join("src/lib.rs"), "pub fn f(x: u8) -> u8  { x }").unwrap();
    let out = update(root, true);
    assert_eq!(out.status.code(), Some(2), "{out:?}");
    assert!(String::from_utf8_lossy(&out.stderr).contains("cargo verificable init"));
    assert_eq!(fs::read(root.join(TEST)).unwrap(), saved);
    assert_eq!(fs::read_dir(root.join("tests")).unwrap().count(), 1);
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
    assert!(test.contains("(\"increment\", Mode::Contracts)"));
    assert!(test.contains("(\"valid_length\", Mode::Contracts)"));
    assert!(test.contains("let conditional: &[&str] = &[\"increment\"];"));
    assert!(test.contains("Scope::File"));
    fs::write(&src, include_str!("../cases/plain.rs")).unwrap();
    assert!(!init(root, &[]).status.success());
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), test);
}

#[test]
fn pins_the_selected_function_and_refuses_to_retarget() {
    let dir = package(DEV);
    let root = dir.path();
    let src = root.join("src/lib.rs");
    fs::write(&src, include_str!("../cases/packet.rs")).unwrap();
    assert!(!init(root, &["--function", "absent"]).status.success());
    assert!(!root.join(TEST).exists());
    let out = init(root, &["--function", "increment", "--", "src/lib.rs"]);
    assert!(out.status.success(), "{out:?}");
    let test = fs::read_to_string(root.join(TEST)).unwrap();
    assert!(test.contains("(\"increment\", Mode::Contracts)"));
    assert!(test.contains("Some(\"increment\")"));
    assert!(test.contains("Scope::Function"));
    assert!(!test.contains("valid_length"));
    assert!(!init(root, &["--function", "valid_length"]).status.success());
    assert_eq!(fs::read_to_string(root.join(TEST)).unwrap(), test);
}

#[test]
fn preserves_three_manual_tests_and_adds_only_the_missing_target() {
    for auto in [false, true] {
        let dir = package(&format!(
            "autotests={auto}\n{DEV}\n\
             [[test]]\nname='suite'\npath='tests.rs'\n\
             [[test]]\nname='tx_decode_heap'\npath='tx_decode_heap_tests.rs'\n\
             [[test]]\nname='rpc_diagnostics'\npath='rpc_diagnostics_tests.rs'\n\
             # keep this comment"
        ));
        let root = dir.path();
        for file in [
            "tests.rs",
            "tx_decode_heap_tests.rs",
            "rpc_diagnostics_tests.rs",
        ] {
            fs::write(root.join(file), "#[test] fn existing() {}").unwrap();
        }
        let manifest = root.join("Cargo.toml");
        let before = fs::read_to_string(&manifest).unwrap().replace('\n', "\r\n");
        fs::write(&manifest, &before).unwrap();
        let expected = if auto {
            before
        } else {
            format!("{before}\r\n\r\n[[test]]\r\nname = \"verificable\"\r\npath = \"{TEST}\"\r\n")
        };
        for _ in 0..2 {
            let result = init(root, &[]);
            assert!(result.status.success(), "{result:?}");
            assert_eq!(fs::read_to_string(&manifest).unwrap(), expected);
            assert!(!root.join("Cargo.lock").exists());
        }
        let output = Command::new(env!("CARGO"))
            .args(["metadata", "--no-deps", "--frozen", "--format-version", "1"])
            .current_dir(root)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        let info: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let mut names: Vec<_> = info["packages"][0]["targets"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|t| t["kind"][0] == "test" && t["test"] == true)
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(
            names,
            ["rpc_diagnostics", "suite", "tx_decode_heap", "verificable"]
        );
    }
}

#[test]
fn reuses_an_enabled_explicit_target_but_rejects_collisions_and_disabled_targets() {
    let existing = format!("autotests=false\n{DEV}\n[[test]]\nname='verificable'\npath='{TEST}'");
    let dir = package(&existing);
    let out = init(dir.path(), &[]);
    assert!(out.status.success(), "{out:?}");
    assert_eq!(
        fs::read_to_string(dir.path().join("Cargo.toml")).unwrap(),
        format!("{PACKAGE}{existing}")
    );
    for conflict in [
        format!("{existing}\nharness=false"),
        format!("{existing}\ntest=false"),
        format!("{existing}\nrequired-features=['extra']\n[features]\nextra=[]"),
        format!("{existing}\n[[test]]\nname='verificable'\npath='other.rs'"),
        format!("{DEV}\n[[test]]\nname='verificable'\npath='user.rs'"),
        format!("{DEV}\n[[test]]\nname='user'\npath='./{TEST}'"),
        format!("{DEV}\n[[bin]]\nname='user'\npath='{TEST}'"),
        format!("{DEV}\n[[test]]\nname='verificable'\nharness=false"),
    ] {
        let dir = package(&conflict);
        let root = dir.path();
        assert!(!init(root, &[]).status.success(), "{conflict}");
        assert_eq!(
            fs::read_to_string(root.join("Cargo.toml")).unwrap(),
            format!("{PACKAGE}{conflict}")
        );
        assert!(!root.join("tests").exists());
    }
}

#[test]
fn requires_a_compatible_version_before_writing_the_test() {
    for (req, expected) in [
        ("=0.1.0", false),
        ("=0.1.1", false),
        ("=0.1.2-rc.1", false),
        ("<0.1.2", false),
        ("^0.1", false),
        ("=0.1.2", true),
        ("0.1.2", true),
        (">=0.1.2, <0.2", true),
        (">0.1.1", true),
        ("=0.1.3", true),
        ("=0.2.0", true),
        ("=0.3.0", true),
        ("=0.3.1", true),
        (concat!("=", env!("CARGO_PKG_VERSION")), true),
    ] {
        let manifest = format!("autotests=false\n[dev-dependencies]\nverificable='{req}'");
        let dir = package(&manifest);
        let root = dir.path();
        let result = init(root, &[]);
        assert_eq!(result.status.success(), expected, "{req}: {result:?}");
        assert_eq!(root.join(TEST).exists(), expected);
        assert!(!root.join("Cargo.lock").exists());
        if !expected {
            assert_eq!(result.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&result.stderr).contains("0.1.2 or newer"));
            assert_eq!(
                fs::read_to_string(root.join("Cargo.toml")).unwrap(),
                format!("{PACKAGE}{manifest}")
            );
        }
    }
}

#[test]
fn property_test_registration_requires_the_testing_api() {
    for (req, expected) in [
        ("=0.1.2", false),
        ("=0.2.0-rc.1", false),
        ("=0.2.0", true),
        ("=0.3.0", true),
        ("=0.3.1", true),
        (concat!("=", env!("CARGO_PKG_VERSION")), true),
        ("0.2", true),
    ] {
        let dir = package(&format!("[dev-dependencies]\nverificable='{req}'"));
        let root = dir.path();
        let result = init(root, &["--test"]);
        assert_eq!(result.status.success(), expected, "{req}: {result:?}");
        assert_eq!(root.join("tests/verificable_tested.rs").exists(), expected);
        assert!(!root.join("Cargo.lock").exists());
        if !expected {
            assert_eq!(result.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&result.stderr).contains("0.2.0 or newer"));
        }
    }
}

#[test]
fn checks_locked_direct_version_without_rewriting_the_lock() {
    for (edge, pinned, expected) in [
        ("verificable", "0.1.0", false),
        ("verificable", "0.1.1", false),
        ("verificable", "0.1.2", true),
        (
            "verificable 0.1.1 (registry+https://example.org)",
            "0.1.1",
            false,
        ),
        ("verificable 0.1.2", "0.1.2", true),
    ] {
        let dir = package("autotests=false\n[dev-dependencies]\nverificable='0.1'");
        let root = dir.path();
        let lock = root.join("Cargo.lock");
        let mut contents = format!(
            "version = 4\n[[package]]\nname='consumer'\nversion='0.1.0'\ndependencies=['{edge}']\n[[package]]\nname='verificable'\nversion='{pinned}'\n"
        );
        if edge.contains(' ') {
            let other = if expected { "0.1.1" } else { "0.1.2" };
            contents.push_str(&format!(
                "[[package]]\nname='verificable'\nversion='{other}'\n"
            ));
        }
        fs::write(&lock, &contents).unwrap();
        let result = init(root, &[]);
        assert_eq!(result.status.success(), expected, "{edge}: {result:?}");
        assert_eq!(root.join(TEST).exists(), expected);
        if !expected {
            assert_eq!(result.status.code(), Some(2));
            assert!(String::from_utf8_lossy(&result.stderr).contains(concat!(
                "cargo update -p verificable --precise ",
                env!("CARGO_PKG_VERSION")
            )));
        }
        assert_eq!(fs::read_to_string(lock).unwrap(), contents);
    }
}

#[test]
fn checks_the_inherited_version_of_a_path_dependency() {
    let dir = package(
        "[workspace]\nmembers=['dep']\n[workspace.package]\nversion='0.1.1'\n[dev-dependencies]\nverificable={path='dep'}",
    );
    let root = dir.path();
    fs::create_dir_all(root.join("dep/src")).unwrap();
    fs::write(root.join("dep/src/lib.rs"), "").unwrap();
    fs::write(
        root.join("dep/Cargo.toml"),
        "[package]\nname='verificable'\nversion.workspace=true\nedition='2024'",
    )
    .unwrap();
    let out = init(root, &[]);
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("0.1.2"),
        "{out:?}"
    );
    assert!(!root.join(TEST).exists());
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn workspace_inheritance_is_explicit_and_local_to_the_member() {
    let root = tempfile::tempdir().unwrap();
    let member = root.path().join("member");
    let sibling = root.path().join("sibling");
    fs::create_dir_all(sibling.join("src")).unwrap();
    fs::write(sibling.join("src/lib.rs"), "").unwrap();
    let other = PACKAGE.replace("consumer", "sibling");
    fs::write(
        sibling.join("Cargo.toml"),
        format!("{other}[[test]]\nname='other'\npath='../member/{TEST}'"),
    )
    .unwrap();
    fs::create_dir_all(member.join("src")).unwrap();
    fs::write(member.join("src/lib.rs"), include_str!("../cases/plain.rs")).unwrap();
    fs::write(root.path().join("Cargo.toml"), "[workspace]\nmembers=['member','sibling']\nresolver='2'\n[workspace.dependencies]\nverificable='0.1.2'").unwrap();
    fs::write(member.join("Cargo.toml"), PACKAGE).unwrap();
    assert!(!init(&member, &[]).status.success());
    fs::write(
        member.join("Cargo.toml"),
        format!("{PACKAGE}[dev-dependencies]\nverificable.workspace=true"),
    )
    .unwrap();
    let conflict = init(&member, &[]);
    assert!(!conflict.status.success());
    assert!(String::from_utf8_lossy(&conflict.stderr).contains("another workspace member"));
    assert!(!member.join("tests").exists());
    fs::write(sibling.join("Cargo.toml"), other).unwrap();
    let result = init(&member, &[]);
    assert!(result.status.success(), "{result:?}");
    assert!(member.join(TEST).is_file());
    assert!(!sibling.join("tests").exists());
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

#[cfg(unix)]
#[test]
fn another_target_cannot_share_the_generated_file_through_a_link() {
    let dir = package(&format!(
        "autotests=false\n{DEV}\n[[test]]\nname='other'\npath='src/alias.rs'"
    ));
    let root = dir.path();
    let before = fs::read(root.join("Cargo.toml")).unwrap();
    std::os::unix::fs::symlink("../tests/verificable.rs", root.join("src/alias.rs")).unwrap();
    assert!(!init(root, &[]).status.success());
    assert!(root.join("src/alias.rs").is_symlink());
    assert!(!root.join("tests").exists());
    assert_eq!(fs::read(root.join("Cargo.toml")).unwrap(), before);
}

#[cfg(unix)]
#[test]
fn failed_metadata_check_restores_the_manifest_and_only_removes_new_files() {
    use std::os::unix::fs::PermissionsExt;
    for already_exists in [false, true] {
        let dir = package(&format!("autotests=false\n{DEV}\n# preserve me"));
        let root = dir.path();
        let manifest = root.join("Cargo.toml");
        let before = fs::read(&manifest).unwrap();
        fs::set_permissions(&manifest, fs::Permissions::from_mode(0o640)).unwrap();
        let installed = if already_exists {
            assert!(init(root, &[]).status.success());
            fs::write(&manifest, &before).unwrap();
            Some(fs::read(root.join(TEST)).unwrap())
        } else {
            None
        };
        let cargo = root.join("cargo-check");
        fs::write(
            &cargo,
            r#"#!/bin/sh
test -z "$UNRELATED_INPUT$RUSTFLAGS$HTTPS_PROXY" || exit 19
test "$CARGO_NET_OFFLINE" = true || exit 20
if grep -q 'tests/verificable.rs' Cargo.toml && test -f tests/verificable.rs; then
    echo "post-registration failure" >&2
    exit 1
fi
exec cargo "$@"
"#,
        )
        .unwrap();
        fs::set_permissions(&cargo, fs::Permissions::from_mode(0o700)).unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["verificable", "init"])
            .env("CARGO", &cargo)
            .env("UNRELATED_INPUT", "omit")
            .env("HTTPS_PROXY", "http://localhost:1")
            .env("RUSTFLAGS", "--blocked")
            .current_dir(root)
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
        assert!(String::from_utf8_lossy(&out.stderr).contains("post-registration failure"));
        assert_eq!(fs::read(&manifest).unwrap(), before);
        assert_eq!(
            fs::metadata(&manifest).unwrap().permissions().mode() & 0o777,
            0o640
        );
        assert_eq!(fs::read(root.join(TEST)).ok(), installed);
        assert_eq!(root.join("tests").exists(), already_exists);
        assert!(!root.join("Cargo.lock").exists());
    }
}
