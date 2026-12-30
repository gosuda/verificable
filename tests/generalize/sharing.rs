use super::*;

const FILE: &str = "ledger/src/checks.rs";
const CASE: &str = "#[test] fn small_order() { let n = 4; assert_eq!(crate::quote(n), n); }\n";

fn workspace(load: &str) -> TempDir {
    let dir = tempdir().unwrap();
    let root = dir.path();
    put(
        root,
        "Cargo.toml",
        "[workspace]\nresolver='2'\nmembers=['ledger','orders']\ndefault-members=['ledger']\n",
    );
    for name in ["ledger", "orders"] {
        put(
            root,
            &format!("{name}/Cargo.toml"),
            &format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n"),
        );
    }
    put(root, FILE, CASE);
    put(
        root,
        "ledger/src/lib.rs",
        "pub fn quote(n: u8) -> u8 { n }\n#[cfg(test)] mod checks;\n",
    );
    put(
        root,
        "orders/src/lib.rs",
        &format!(
            "pub fn quote(n: u8) -> u8 {{ n.min(10) }}\n#[cfg(test)] mod checks {{\n{load}\n}}\n"
        ),
    );
    dir
}

fn held(root: &Path, reason: &str) {
    let consumer = read(root, "orders/src/lib.rs");
    let lock = fs::read(root.join("Cargo.lock")).ok();
    for args in [
        &[][..],
        &["--all-tests"],
        &["--all-tests", "--write"],
        &["--all-tests", "--replace"],
    ] {
        let out = generalize(root, args, 0).replace('\\', "/");
        assert!(
            out.lines()
                .any(|line| line.contains("function=checks::small_order ")
                    && line.contains("action=hold")
                    && line.contains(reason)),
            "{consumer}\n{out}"
        );
        assert!(
            !out.contains("package=orders") && !out.contains("action=convert"),
            "{out}"
        );
        assert_eq!(read(root, FILE), CASE);
        assert_eq!(read(root, "orders/src/lib.rs"), consumer);
        assert_eq!(fs::read(root.join("Cargo.lock")).ok(), lock);
    }
}

#[test]
fn a_non_default_member_can_load_the_same_test_through_a_macro() {
    for load in [
        r#"include!("../../ledger/src/checks.rs");"#,
        r#"macro_rules! file { () => { "../../ledger/src/checks.rs" } }
           include!(file!());"#,
        r#"macro_rules! load_cases { () => { include!("../../ledger/src/checks.rs"); }; }
           load_cases!();"#,
        r#"macro_rules! load { ($file:expr) => { include!($file); } }
           macro_rules! delegate { ($path:literal) => { load!($path); } }
           delegate!("../../ledger/src/checks.rs");"#,
        r#"use std::include as cases;
           macro_rules! load {
               (start) => { load!(next); };
               (next) => { cases!("../../ledger/src/checks.rs"); };
           }
           load!(start);"#,
        r#"macro_rules! load { ($callback:ident) => { $callback!("../../ledger/src/checks.rs"); } }
           macro_rules! delegate { ($loader:ident) => { $loader!(include); } }
           delegate!(load);"#,
    ] {
        let dir = workspace(load);
        let root = dir.path();
        let before = cargo(root, &["--workspace", "--lib"], 0);
        assert_eq!(before.matches("1 passed").count(), 2, "{before}");
        held(root, "multiple Cargo targets");
        let after = cargo(root, &["--locked", "--workspace", "--lib"], 0);
        assert_eq!(after.matches("1 passed").count(), 2, "{after}");
    }
}

#[test]
fn separate_copies_and_unrelated_macros_allow_the_selected_test_to_change() {
    let dir = workspace(
        r#"
        macro_rules! unrelated { () => { const _: &str = "include!(unknown!())"; } }
        unrelated!();
        macro_rules! unused { () => { include!(unresolved!()); } }
        macro_rules! load { ($file:literal) => { include!($file,); } }
        #[cfg(any())] load!("../../ledger/src/checks.rs");
        load!("checks.rs");
    "#,
    );
    let root = dir.path();
    put(root, "orders/src/checks.rs", CASE);
    let before = cargo(root, &["--workspace", "--lib"], 0);
    assert_eq!(before.matches("1 passed").count(), 2, "{before}");
    let lock = read(root, "Cargo.lock");
    let preview = generalize(root, &[], 0);
    assert!(preview.contains("action=convert"), "{preview}");
    assert_eq!(read(root, FILE), CASE);
    for mode in ["--write", "--replace"] {
        let out = generalize(root, &["--all-tests", mode], 0);
        assert!(out.contains("Updated 1 file"), "{out}");
        assert_ne!(read(root, FILE), CASE);
        assert_eq!(read(root, "orders/src/checks.rs"), CASE);
        assert_eq!(read(root, "Cargo.lock"), lock);
        let after = cargo(root, &["--locked", "--workspace", "--lib"], 0);
        assert_eq!(after.contains("2 passed"), mode == "--write", "{after}");
        assert_eq!(
            after.matches("1 passed").count(),
            if mode == "--write" { 1 } else { 2 },
            "{after}"
        );
    }
}

#[test]
fn an_external_module_resolves_a_parent_rule_relative_to_the_call() {
    let dir = workspace("");
    let root = dir.path();
    put(
        root,
        "orders/src/lib.rs",
        r#"pub fn quote(n: u8) -> u8 { n.min(10) }
        macro_rules! load { () => { include!("../../../ledger/src/checks.rs"); } }
        #[cfg(test)] mod nested;"#,
    );
    put(root, "orders/src/nested/mod.rs", "load!();");
    cargo(root, &["--workspace", "--lib"], 0);
    held(root, "multiple Cargo targets");

    put(
        root,
        "orders/src/lib.rs",
        r#"pub fn quote(n: u8) -> u8 { n.min(10) }
        macro_rules! concat { ($s:expr) => { "../../../ledger/src/checks.rs" } }
        macro_rules! load { () => { include!(concat!("/other.rs")); } }
        #[cfg(test)] mod nested;"#,
    );
    held(root, "unresolved include! at orders/src/nested/mod.rs:1");
    cargo(root, &["--locked", "--workspace", "--lib"], 0);

    put(
        root,
        "orders/src/lib.rs",
        r#"pub fn quote(n: u8) -> u8 { n.min(10) }
        #[cfg(test)] #[macro_use] mod helpers;
        #[cfg(test)] mod checks { load!(); }"#,
    );
    put(
        root,
        "orders/src/helpers/mod.rs",
        r#"macro_rules! load { () => { include!("../../ledger/src/checks.rs"); } }"#,
    );
    held(root, "multiple Cargo targets");
    cargo(root, &["--locked", "--workspace", "--lib"], 0);
}

#[test]
fn an_unknown_path_holds_edits_without_running_build_scripts_or_procedural_macros() {
    let dir = workspace(
        r#"macro_rules! load { () => { include!(paths::file!()); } }
           load!();"#,
    );
    let root = dir.path();
    let built = root.join("built");
    let expanded = root.join("expanded");
    put(
        root,
        "ledger/build.rs",
        &format!(r#"fn main() {{ std::fs::write({built:?}, "yes").unwrap(); }}"#),
    );
    put(
        root,
        "orders/Cargo.toml",
        &format!(
            "{}\n[dependencies]\npaths={{path='../paths'}}\n",
            read(root, "orders/Cargo.toml")
        ),
    );
    put(
        root,
        "paths/Cargo.toml",
        "[package]\nname='paths'\nversion='0.1.0'\nedition='2021'\n[lib]\nproc-macro=true\n",
    );
    put(
        root,
        "paths/src/lib.rs",
        &format!(
            r#"
            extern crate proc_macro;
            #[proc_macro]
            pub fn file(_: proc_macro::TokenStream) -> proc_macro::TokenStream {{
                std::fs::write({expanded:?}, "yes").unwrap();
                "\"../../ledger/src/checks.rs\"".parse().unwrap()
            }}"#
        ),
    );
    held(root, "unresolved include! at orders/src/lib.rs:4");
    assert!(!built.exists() && !expanded.exists() && !root.join("target").exists());
    // Check that both probes fire when Cargo actually compiles this fixture.
    cargo(root, &["--workspace", "--lib"], 0);
    assert!(built.exists() && expanded.exists());
}

#[test]
fn an_inherited_rule_with_an_unknown_directory_only_holds_matching_file_names() {
    let dir = workspace("");
    let root = dir.path();
    put(
        root,
        "orders/src/lib.rs",
        r#"macro_rules! load {
            () => { include!(concat!(env!("TEST_ROOT"), "/checks.rs")); }
            ($dir:expr) => { include!(concat!($dir, "/checks.rs")); }
        }
        #[cfg(test)] mod checks {
            macro_rules! outer { () => { load!(); } }
            outer!();
        }"#,
    );
    put(
        root,
        "ledger/src/lib.rs",
        &format!(
            "{}#[cfg(test)] mod local;\n",
            read(root, "ledger/src/lib.rs")
        ),
    );
    put(root, "ledger/src/local.rs", CASE);
    let out = generalize(root, &[], 0);
    for (module, action) in [("checks", "hold"), ("local", "convert")] {
        assert!(
            out.lines().any(
                |line| line.contains(&format!("function={module}::small_order "))
                    && line.contains(&format!("action={action}"))
            ),
            "{out}"
        );
    }
}
