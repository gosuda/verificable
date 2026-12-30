use super::*;

#[test]
fn cargo_default_members_custom_paths_and_module_rules() {
    let dir = package();
    let root = dir.path();
    let manifest = read(root, "Cargo.toml");
    put(
        root,
        "Cargo.toml",
        &format!(
            "{manifest}\n[workspace]\nmembers=['store']\ndefault-members=['store']\nresolver='2'\n"
        ),
    );
    put(
        root,
        "tests/refund.rs",
        "#[test] fn excluded_package() { panic!() }",
    );
    put(
        root,
        "store/Cargo.toml",
        r#"
[package]
name = "store"
version = "1.0.0"
edition = "2024"
autotests = false
[lib]
name = "rules"
path = "logic/source.rs"
[[bin]]
name = "tool"
path = "cmd/entry.rs"
[[test]]
name = "refund"
path = "qa/returns.rs"
[[test]]
name = "special"
path = "qa/custom.rs"
harness = false
[[test]]
name = "opt-in"
path = "qa/feature.rs"
required-features = ["extra"]
[features]
extra = []
"#,
    );
    put(
        root,
        "store/logic/source.rs",
        r#"pub mod engine;
#[cfg(test)]
#[path = "unit cases.rs"]
mod local;
"#,
    );
    put(
        root,
        "store/logic/engine.rs",
        "pub fn id(x: u8) -> u8 { x }\n#[cfg(test)] mod tests;\n",
    );
    put(
        root,
        "store/logic/engine/tests.rs",
        "use super::*;\n#[test] fn in_file() { let n = 8; assert_eq!(id(n), n); }\n",
    );
    put(
        root,
        "store/logic/unit cases.rs",
        "#[test] fn with_path() { let n = 9; assert_eq!(n, crate::engine::id(n)); }\n",
    );
    put(
        root,
        "store/cmd/entry.rs",
        r#"fn main() {}
#[cfg(test)]
mod unit {
    #[test]
    fn cli() {
        let n = 0;
        assert!(rules::engine::id(n) == n);
    }
}
"#,
    );
    put(
        root,
        "store/qa/returns.rs",
        "#[path = \"nested/refund case.rs\"] mod scenarios;\n",
    );
    put(
        root,
        "store/qa/nested/refund case.rs",
        r#"use rules::engine::{id as keep};
#[test]
fn alias() { let amount = 5; assert_eq!(keep(amount), amount); }
#[test]
fn unrelated_failure() { panic!("must not run during validation"); }
"#,
    );
    let held = "#[test] fn outside() { let x = 0; assert_eq!(rules::engine::id(x), x); }\n";
    put(root, "store/qa/custom.rs", held);
    put(root, "store/qa/feature.rs", held);
    put(
        root,
        "store/tests/stray.rs",
        "#[test] fn auto_disabled() {}",
    );
    let preview = generalize(root, &[], 0).replace('\\', "/");
    for name in [
        "engine::tests::in_file",
        "local::with_path",
        "unit::cli",
        "scenarios::alias",
        "store/qa/nested/refund case.rs:3",
        "harness = false",
        "requires features",
    ] {
        assert!(preview.contains(name), "{name} absent in {preview}");
    }
    assert_eq!(preview.matches("action=convert").count(), 4, "{preview}");
    assert!(!preview.contains("auto_disabled") && !preview.contains("excluded_package"));
    let filtered = generalize(root, &["--test", "refund"], 0);
    assert!(filtered.contains("scenarios::alias") && !filtered.contains("unit::cli"));
    assert!(!root.join("Cargo.lock").exists());

    generalize(root, &["--replace", "--all-tests"], 0);
    assert_eq!(read(root, "store/qa/custom.rs"), held);
    assert_eq!(read(root, "store/qa/feature.rs"), held);
    assert_eq!(
        read(root, "tests/refund.rs"),
        "#[test] fn excluded_package() { panic!() }"
    );
    assert!(!root.join("Cargo.lock").exists());
    assert!(!root.join("target").exists());
    let unit = cargo(root, &["--lib"], 0);
    assert!(unit.contains("2 passed"), "{unit}");
    let bin = cargo(root, &["--bin", "tool", "--", "--exact", "unit::cli"], 0);
    assert!(bin.contains("1 passed"), "{bin}");
    let integration = cargo(
        root,
        &["--test", "refund", "--", "--exact", "scenarios::alias"],
        0,
    );
    assert!(integration.contains("1 passed"), "{integration}");
}

#[test]
fn no_conversion_without_a_rule_or_for_unsupported_test_semantics() {
    let dir = package();
    let root = dir.path();
    let cases = r#"use shop::refund;
#[test] fn one_answer() { assert_eq!(refund(8, 1), 1); }
#[test] fn two_answers() { assert_eq!(refund(8, 2), 2); assert_eq!(refund(8, 3), 3); }
#[test] fn single_bool() { assert!(refund(8, 9) == 8); }
#[test] fn constant() { let n = 7; assert_eq!(refund(n, 8), 7); }
#[test] fn circular() { assert_eq!(refund(7, 9), refund(7, 9)); }
#[test] fn side_effect() { std::fs::write("never", "run").unwrap(); }
#[test] fn network() { let _ = std::net::TcpStream::connect("127.0.0.1:1"); }
#[test] #[ignore] fn ignored() { let n = 8; assert!(refund(n, 3) <= n); }
#[test] #[should_panic] fn expected_panic() { panic!() }
#[cfg(any())] #[test] fn inactive() { let n = 8; assert!(refund(n, 3) <= n); }
#[test] async fn special() { }
mod asynchronous { #[tokio::test] async fn special() { tokio::spawn(async {}); } }
"#;
    put(root, "tests/unusual.rs", cases);
    put(
        root,
        "build.rs",
        "compile_error!(\"no Cargo test should run\");",
    );
    let lock = "# The existing lockfile must survive even a preview.\nversion = 4\n";
    put(root, "Cargo.lock", lock);
    for args in [
        &[][..],
        &["--all-tests"],
        &["--all-tests", "--write"],
        &["--replace", "--all-tests"],
    ] {
        let plan = generalize(root, args, 0);
        assert!(!plan.contains("action=convert"), "{plan}");
        assert!(
            plan.lines()
                .any(|l| l.contains("asynchronous::special") && l.contains("dst_test!")),
            "{plan}"
        );
        for reason in [
            "fixed expected value",
            "unsupported",
            "ignored test",
            "should_panic",
            "conditional",
            "synchronous",
            "dst_test!",
        ] {
            assert!(plan.contains(reason), "{reason}: {plan}");
        }
        assert_eq!(read(root, "tests/unusual.rs"), cases);
        assert_eq!(read(root, "Cargo.lock"), lock);
        assert!(!root.join("target").exists());
        assert!(!root.join("never").exists());
    }
}

#[test]
fn missing_and_shared_module_files_are_reported_without_editing_them() {
    let dir = package();
    let root = dir.path();
    let test = "#[test] fn shared() { let n = 4; assert!(shop::refund(n, 8) <= n); }";
    put(root, "tests/shared/mod.rs", test);
    put(root, "tests/a.rs", "mod shared;\nmod missing;\n");
    put(root, "tests/b.rs", "mod shared;\n");
    let output = generalize(root, &["--all-tests", "--write"], 0);
    assert!(output.contains("cannot find missing.rs"), "{output}");
    assert!(output.contains("multiple Cargo targets"), "{output}");
    assert_eq!(read(root, "tests/shared/mod.rs"), test);
}

#[test]
fn complementary_feature_declarations_load_one_module_in_both_builds() {
    let dir = package();
    let root = dir.path();
    let manifest = read(root, "Cargo.toml");
    put(
        root,
        "Cargo.toml",
        &format!("{manifest}\n[features]\nextra=[]\n"),
    );
    let library = r#"#[cfg(not(feature = "extra"))]
mod checks;
#[cfg(feature = "extra")]
/// Public when enabled.
pub mod checks;
"#;
    put(root, "src/lib.rs", library);
    put(
        root,
        "src/checks.rs",
        "pub fn id(n: u8) -> u8 { n }\n#[cfg(test)] mod cases;",
    );
    let test = "#[test] fn bound() { let n = 1; assert_eq!(crate::checks::id(n), n); }";
    put(root, "src/checks/cases.rs", test);
    for args in [
        &[][..],
        &["--all-tests", "--write"],
        &["--all-tests", "--replace"],
    ] {
        let report = generalize(root, args, 0);
        assert_eq!(
            report.matches("function=checks::cases::bound ").count(),
            1,
            "{report}"
        );
        assert_eq!(report.matches("action=convert").count(), 1, "{report}");
        assert_eq!(read(root, "src/lib.rs"), library);
        if args.is_empty() {
            assert_eq!(read(root, "src/checks/cases.rs"), test);
            continue;
        }
        let passed = if args.contains(&"--write") {
            "2 passed"
        } else {
            "1 passed"
        };
        for build in [&["--lib"][..], &["--lib", "--features", "extra"]] {
            let out = cargo(root, build, 0);
            assert!(out.contains(passed), "{out}");
        }
    }
}

#[test]
fn duplicate_tests_keep_conditional_holds_and_all_owners() {
    let dir = package();
    let root = dir.path();
    let test = "#[test] fn bound() { let n = 1; assert!(crate::refund(n, 9) <= n); }";
    let library = read(root, "src/lib.rs");
    put(root, "src/checks.rs", test);
    for declarations in [
        r#"mod checks; #[cfg(feature="x")] mod checks;"#,
        r#"#[cfg(feature="x")] mod checks; mod checks;"#,
        r#"#[cfg(feature="x")] mod checks; #[cfg(not(feature="y"))] mod checks;"#,
        r#"#[cfg(feature="x")] #[cfg(unix)] mod checks; #[cfg(not(feature="x"))] mod checks;"#,
        r#"#[cfg(feature="x")] mod checks; #[cfg(not(feature="x"))] mod checks; mod checks;"#,
        r#"#[cfg(feature="x")] mod checks; macro_rules! value { () => { 1 } } #[cfg(not(feature="x"))] mod checks;"#,
        r#"#[cfg(feature="x")] mod checks; #[cfg(not(feature="x"))] #[cfg_attr(test, path="alt.rs")] mod checks;"#,
    ] {
        put(root, "src/lib.rs", &format!("{library}{declarations}"));
        let report = generalize(root, &["--all-tests", "--write"], 0);
        assert_eq!(
            report.matches("function=checks::bound ").count(),
            1,
            "{declarations}: {report}"
        );
        assert!(
            report.contains("conditional module") && report.contains("Discovered 1 test"),
            "{report}"
        );
        assert!(!report.contains("action=convert"), "{report}");
        assert_eq!(read(root, "src/checks.rs"), test);
    }
    let pair = r#"#[cfg(feature="x")] mod checks; #[cfg(not(feature="x"))] mod checks;"#;
    put(root, "src/lib.rs", &format!("{library}{pair}"));
    put(
        root,
        "tests/other.rs",
        r#"#[path="../src/checks.rs"] mod checks;"#,
    );
    let report = generalize(root, &["--all-tests", "--replace"], 0);
    assert_eq!(
        report.matches("function=checks::bound ").count(),
        2,
        "{report}"
    );
    assert_eq!(
        report.matches("multiple Cargo targets").count(),
        2,
        "{report}"
    );
    assert_eq!(read(root, "src/checks.rs"), test);
}

#[test]
fn discovery_distinguishes_paths_modules_and_source_lines() {
    let dir = package();
    let root = dir.path();
    let test = "#[test] fn bound() { let n = 1; assert!(shop::refund(n, 9) <= n); }";
    // The same checks.rs resolves mod inner relative to two different
    // directories. The second load shares its child with the other module.
    put(root, "tests/branches.rs", "mod common;");
    put(
        root,
        "tests/common/checks.rs",
        &format!("mod inner;\n{test}"),
    );
    put(root, "tests/common/checks/inner.rs", test);
    put(root, "tests/common/inner.rs", test);
    put(
        root,
        "tests/common/mod.rs",
        &format!(
            r#"
#[cfg(feature="x")] mod checks;
#[cfg(not(feature="x"))] #[path="checks.rs"] mod checks;
#[path="inner.rs"] mod other;
#[cfg(feature="x")] mod local {{ {test} }}
#[cfg(not(feature="x"))] mod local {{ {test} }}
mod repeated {{ {test} }} #[cfg(test)] mod repeated {{ {test} }}
"#
        ),
    );
    let out = generalize(root, &["--test", "branches"], 0).replace('\\', "/");
    for (name, count) in [
        ("checks", 1),
        ("checks::inner", 2),
        ("other", 1),
        ("local", 2),
        ("repeated", 2),
    ] {
        assert_eq!(
            out.matches(&format!("function=common::{name}::bound "))
                .count(),
            count,
            "{out}"
        );
    }
    assert!(
        out.contains("common/checks/inner.rs:1") && out.contains("common/inner.rs:1"),
        "{out}"
    );
    assert!(
        out.contains("Discovered 8 test")
            && !out.contains("action=convert")
            && out.contains("ambiguous test declarations")
            && out.contains("multiple Cargo targets"),
        "{out}"
    );
}

#[test]
fn target_filter_does_not_hide_a_second_owner_of_the_same_file() {
    let dir = package();
    let root = dir.path();
    let path = "tests/common/cases.rs";
    put(root, path, REFUND);
    put(
        root,
        "tests/refund.rs",
        "#[path = \"common/cases.rs\"] mod first;",
    );
    put(
        root,
        "tests/other.rs",
        "#[path = \"common/cases.rs\"] mod second;",
    );
    let filtered = generalize(root, &["--test", "refund"], 0);
    assert!(filtered.contains("function=first::capped"), "{filtered}");
    assert!(!filtered.contains("target=other") && !filtered.contains("second::"));
    for output in [
        filtered,
        generalize(root, &[], 0),
        generalize(root, &["--all-tests", "--write"], 0),
        generalize(root, &["--all-tests", "--replace"], 0),
    ] {
        assert!(!output.contains("action=convert"), "{output}");
        assert!(
            output.contains("action=hold") && output.contains("multiple Cargo targets"),
            "{output}"
        );
        assert_eq!(read(root, path), REFUND);
    }
}

fn stock_workspace() -> TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "Cargo.toml",
        "[workspace]\nresolver='2'\nmembers=['stock','counter']\ndefault-members=['stock']\n",
    );
    for package in ["stock", "counter"] {
        put(
            root,
            &format!("{package}/Cargo.toml"),
            &format!("[package]\nname='{package}'\nversion='0.1.0'\nedition='2021'\n"),
        );
    }
    put(
        root,
        "stock/src/lib.rs",
        "pub fn units(n: u8) -> u8 { n }\n#[cfg(test)] mod checks;\n",
    );
    put(
        root,
        "stock/src/checks.rs",
        "#[test] fn available() { let n = 5; assert_eq!(crate::units(n), n); }\n",
    );
    dir
}

#[test]
fn a_held_workspace_member_still_owns_its_shared_tests() {
    let dir = stock_workspace();
    let root = dir.path();
    let file = "stock/src/checks.rs";
    let test = read(root, file);
    let other = "pub fn units(n: u8) -> u8 { n.max(1) }\n#[cfg(test)] ";
    let path = "#[path = \"../../stock/src/checks.rs\"] mod checks;";
    let selected = "default-members=['stock']\n";
    let unresolved = r#"macro_rules! input { () => { "../../stock/src/checks.rs" } }
#[cfg(test)] mod cases { include!(input!()); }"#;
    for (members, defaults, load) in [
        ("'stock','counter'", "", path),
        ("'counter','stock'", selected, path),
        ("'stock','counter'", selected, unresolved),
        (
            "'counter','stock'",
            selected,
            r#"mod checks { include!("../../stock/src/checks.rs"); }"#,
        ),
        (
            "'counter','stock'",
            selected,
            r#"mod checks {
                macro_rules! input { () => { "../../stock/src/checks.rs" } }
                include!(input!());
            }"#,
        ),
        (
            "'counter','stock'",
            selected,
            r#"mod checks { include!(concat!("../../stock", "/src/checks.rs")); }"#,
        ),
        (
            "'counter','stock'",
            selected,
            r#"mod checks { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../stock/src/checks.rs")); }"#,
        ),
        (
            "'counter','stock'",
            selected,
            r#"mod checks {
                include!(std::concat!(
                    env!("CARGO_MANIFEST_DIR"), core::concat!("/..", "/stock"), "/src/checks.rs",
                ));
            }"#,
        ),
        (
            "'counter','stock'",
            selected,
            r#"#[cfg_attr(test, path = "../../stock/src/checks.rs")] mod checks;"#,
        ),
    ] {
        let consumer = format!("{other}{load}\n");
        put(root, "counter/src/lib.rs", &consumer);
        put(
            root,
            "Cargo.toml",
            &format!("[workspace]\nresolver='2'\nmembers=[{members}]\n{defaults}"),
        );
        let before = cargo(root, &["--workspace", "--lib"], 0);
        assert_eq!(before.matches("1 passed").count(), 2, "{before}");
        let lock = read(root, "Cargo.lock");
        for args in [
            &[][..],
            &["--all-tests"],
            &["--all-tests", "--write"],
            &["--all-tests", "--replace"],
        ] {
            let out = generalize(root, args, 0).replace('\\', "/");
            assert_eq!(
                out.contains("package=counter"),
                defaults.is_empty(),
                "{out}"
            );
            assert!(
                !out.contains("action=convert") && !out.contains("Cargo passed"),
                "{out}"
            );
            let reason = if load == unresolved {
                "unresolved include! at counter/src/lib.rs:3"
            } else {
                "multiple Cargo targets"
            };
            assert!(
                out.lines()
                    .any(|line| line.contains("function=checks::available")
                        && line.contains("action=hold")
                        && line.contains(reason)),
                "{out}"
            );
            assert_eq!(read(root, file), test);
            assert_eq!(read(root, "counter/src/lib.rs"), consumer);
            assert_eq!(read(root, "Cargo.lock"), lock);
        }
        cargo(root, &["--locked", "--workspace", "--lib"], 0);
    }

    // Two independent copies may start with identical bytes.
    let own = r#"mod checks { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/src/checks.rs")); }
#[derive(Debug)] pub struct Entry;
"#;
    put(root, "counter/src/lib.rs", &format!("{other}{own}"));
    put(root, "counter/src/checks.rs", &test);
    let written = generalize(root, &["--all-tests", "--write"], 0);
    assert!(written.contains("Updated 1 file"), "{written}");
    assert_ne!(read(root, file), test);
    assert_eq!(read(root, "counter/src/checks.rs"), test);
    let after = cargo(root, &["--locked", "--workspace", "--lib"], 0);
    assert!(
        after.contains("2 passed") && after.contains("1 passed"),
        "{after}"
    );
    let replaced = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(replaced.contains("Updated 1 file"), "{replaced}");
    assert_eq!(read(root, "counter/src/checks.rs"), test);
    let after = cargo(root, &["--locked", "--workspace", "--lib"], 0);
    assert_eq!(after.matches("1 passed").count(), 2, "{after}");
}

#[test]
fn ambiguous_rules_and_environment_variables_require_review_before_writing() {
    let dir = stock_workspace();
    let root = dir.path();
    let file = "stock/src/checks.rs";
    let original = read(root, file);

    // Discovery cannot rely on an arbitrary environment value or a prior build.
    put(
        root,
        "stock/build.rs",
        r#"compile_error!("unexpected validation");"#,
    );
    put(
        root,
        "counter/src/lib.rs",
        r#"include!(env!("EXAMPLE_DIR"));"#,
    );
    let held = result(
        cli(root)
            .args(["generalize", "--all-tests", "--write"])
            .env("EXAMPLE_DIR", "unrelated.rs")
            .output()
            .unwrap(),
        0,
    );
    assert!(
        held.contains("unresolved include!") && held.contains("No changes needed"),
        "{held}"
    );
    assert_eq!(read(root, file), original);
    assert!(!root.join("Cargo.lock").exists() && !root.join("target").exists());
    for source in [
        // A case-insensitive filesystem can resolve this to checks.rs.
        r#"include!(concat!(env!("OUT_DIR"), "/CHECKS.rs"));"#,
        r#"macro_rules! concat { ($x:expr) => { "own.rs" } } include!(concat!("/other.rs"));"#,
        r#"include!(input!()); macro_rules! input { () => { "own.rs" } }"#,
        r#"macro_rules! input { () => { "own.rs" } } macro_rules! input { () => { "own.rs" } } include!(input!());"#,
        r#"#[cfg(test)] macro_rules! input { () => { "own.rs" } } include!(input!());"#,
        r#"macro_rules! input { () => { "own.rs" }; ($x:expr) => { $x } } include!(input!());"#,
        r#"macro_rules! input { () => { next!() } } include!(input!());"#,
        r#"#[derive(Debug)] struct Entry; macro_rules! input { () => { "own.rs" } } include!(input!());"#,
    ] {
        put(root, "counter/src/lib.rs", source);
        let out = generalize(root, &[], 0);
        assert!(
            out.contains("unresolved include!") && !out.contains("action=convert"),
            "{out}"
        );
    }
}

#[test]
fn inactive_and_disjoint_includes_do_not_block_other_members() {
    let dir = stock_workspace();
    let root = dir.path();
    let file = "stock/src/checks.rs";
    let original = read(root, file);
    let lib = read(root, "stock/src/lib.rs");
    put(
        root,
        "stock/src/lib.rs",
        &format!("{lib}#[cfg(test)] mod other;\n#[cfg(any())] include!(unknown!());"),
    );
    put(root, "stock/src/other.rs", &original);
    put(root, "counter/src/checks.rs", &original);
    put(
        root,
        "counter/src/lib.rs",
        r#"pub fn units(n: u8) -> u8 { n.max(1) }
#[cfg(any())] include!(unknown!());
#[cfg(any())] mod inactive { mod inner { include!(unknown!()); } }
#[cfg(test)] macro_rules! folder { () => { "../../stock/src" } }
#[cfg(test)] mod cases { include!(concat!(folder!(), "/other.rs")); }
#[cfg(test)] mod local {
    macro_rules! input { () => { "checks.rs" } }
    include!(input!());
}
"#,
    );
    let preview = generalize(root, &[], 0);
    for (name, action) in [("checks", "convert"), ("other", "hold")] {
        assert!(
            preview
                .lines()
                .any(|line| line.contains(&format!("function={name}::available"))
                    && line.contains(&format!("action={action}"))),
            "{preview}"
        );
    }
    assert!(!root.join("Cargo.lock").exists());
    for mode in ["--write", "--replace"] {
        let out = generalize(root, &["--all-tests", mode], 0);
        assert!(out.contains("Updated 1 file"), "{out}");
        assert_eq!(read(root, "stock/src/other.rs"), original);
        assert_eq!(read(root, "counter/src/checks.rs"), original);
        cargo(root, &["--workspace", "--lib"], 0);
    }
}

#[test]
fn include_discovery_requires_a_complete_static_path() {
    let dir = package();
    let root = dir.path();
    put(root, "tests/refund.rs", REFUND);
    // A feature might enable this branch. Preview does not ask rustc to expand it.
    put(
        root,
        "tests/other.rs",
        r#"#[cfg(feature = "other")] mod alternate { include!((concat!(("re"), "fund.rs"))); }"#,
    );
    let held = generalize(root, &["--test", "refund"], 0);
    assert!(held.contains("multiple Cargo targets"), "{held}");

    put(
        root,
        "tests/other.rs",
        r#"#[cfg(feature = "other")] mod alternate {
            include!(concat!(env!("EXAMPLE_DIR"), "/tests/refund.rs"));
            include!(concat!("re", custom!(), "fund.rs"));
        }"#,
    );
    let preview = result(
        cli(root)
            .args(["generalize", "--test", "refund"])
            .env("EXAMPLE_DIR", root)
            .output()
            .unwrap(),
        0,
    );
    assert!(preview.contains("action=convert"), "{preview}");
    assert_eq!(read(root, "tests/refund.rs"), REFUND);
    assert!(!root.join("Cargo.lock").exists());
}

#[test]
fn ownership_includes_children_of_an_outside_module_and_unselected_targets() {
    let dir = package();
    let root = dir.path();
    let file = "tests/common/cases.rs";
    put(root, file, REFUND);
    put(
        root,
        "tests/refund.rs",
        "#[path = \"common/cases.rs\"] mod checks;",
    );
    put(root, "tests/common/mod.rs", "mod cases;");
    put(
        root,
        "side/Cargo.toml",
        "[package]\nname='side'\nversion='0.1.0'\nedition='2021'\n",
    );
    put(root, "side/src/lib.rs", "pub fn run() {}");
    put(
        root,
        "side/examples/show.rs",
        "#[path = \"../../tests/common/mod.rs\"] mod common; fn main() {}",
    );
    let manifest = read(root, "Cargo.toml");
    put(
        root,
        "Cargo.toml",
        &format!("{manifest}\n[workspace]\nmembers=['side']\n"),
    );
    for args in [
        &["--test", "refund"][..],
        &["--all-tests", "--write"],
        &["--all-tests", "--replace"],
    ] {
        let out = generalize(root, args, 0);
        assert!(out.contains("multiple Cargo targets"), "{out}");
        assert!(
            !out.contains("action=convert") && !out.contains("package=side"),
            "{out}"
        );
        assert_eq!(read(root, file), REFUND);
        assert!(!root.join("Cargo.lock").exists());
    }
}

#[test]
fn cargo_filters_keep_raw_names_even_in_a_default_edition_crate() {
    let dir = package();
    let root = dir.path();
    put(
        root,
        "Cargo.toml",
        "[package]\nname='shop'\nversion='0.1.0'\n",
    );
    let source = r#"pub fn identity(n: u8) -> u8 { n }
#[cfg(test)]
mod r#type {
    use super::*;
    #[test] fn r#match() {
        let value = 3;
        assert_eq!(identity(value), value);
    }
}
"#;
    put(root, "src/lib.rs", source);
    let preview = generalize(root, &[], 0);
    assert!(preview.contains("function=r#type::r#match"), "{preview}");
    assert!(preview.contains("action=convert"), "{preview}");
    generalize(root, &["--all-tests", "--write"], 0);
    let report = generalize(root, &["--all-tests", "--replace"], 0);
    assert!(
        report.contains("cargo test -p shop --lib -- --exact r#type::r#match"),
        "{report}"
    );
    assert!(
        report.contains("action=merge proposal=merge into r#type::r#match "),
        "{report}"
    );
    let tests = cargo(root, &["--lib", "--", "--exact", "r#type::r#match"], 0);
    assert!(tests.contains("1 passed"), "{tests}");
    let replaced = read(root, "src/lib.rs");
    assert!(replaced.contains("fn r#match()"));
    assert!(!replaced.contains("fn verificable_generalized_match"));
}

#[test]
fn cargo_filters_use_rusts_normalized_module_and_test_names() {
    let dir = package();
    let root = dir.path();
    let decomp = "\u{1100}\u{1161}";
    let source = format!(
        "pub fn identity(n: u8) -> u8 {{ n }}\n\
         #[cfg(test)] mod {decomp} {{\n\
             #[test] fn cafe\u{301}_{decomp}() {{\n\
                 let value = 3;\n\
                 assert_eq!(super::identity(value), value);\n\
             }}\n\
         }}\n"
    );
    put(root, "src/lib.rs", &source);
    let original = "가::café_가";
    let generated = "가::verificable_generalized_café_가";
    assert!(cargo(root, &["--lib", "--", "--exact", original], 0).contains("1 passed"));
    for mode in ["--write", "--replace"] {
        let output = generalize(root, &["--all-tests", mode], 0);
        assert!(output.contains(&format!("--exact {original}")), "{output}");
        if mode == "--write" {
            assert!(output.contains(generated), "{output}");
            assert!(cargo(root, &["--lib", "--", "--exact", generated], 0).contains("1 passed"));
        }
        let contents = read(root, "src/lib.rs");
        assert!(contents.contains(&format!("fn cafe\u{301}_{decomp}()")));
        assert!(generalize(root, &["--all-tests", mode], 0).contains("No changes needed"));
        assert_eq!(read(root, "src/lib.rs"), contents);
    }
}
