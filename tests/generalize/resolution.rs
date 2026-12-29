use super::*;

fn shop_with_contract(attrs: &str) -> TempDir {
    let dir = package();
    let root = dir.path();
    let manifest = read(root, "Cargo.toml");
    put(
        root,
        "Cargo.toml",
        &format!("{manifest}\n[dependencies]\nhax-lib='=0.5.1'\n"),
    );
    put(
        root,
        "src/lib.rs",
        &format!("{attrs}\n{}", read(root, "src/lib.rs")),
    );
    dir
}

#[test]
fn a_local_module_does_not_inherit_the_library_precondition_and_hide_a_failure() {
    let dir = shop_with_contract("#[hax_lib::requires(paid > 0)]");
    let root = dir.path();
    let source = format!(
        r#"mod shop {{
    pub fn refund(paid:u8, requested:u8) -> u8 {{
        if paid == 0 {{ 1 }} else {{ paid.min(requested) }}
    }}
}}
{REFUND}"#
    );
    put(root, "tests/refund.rs", &source);
    let preview = generalize(root, &["--test", "refund"], 0);
    assert!(preview.contains("explicit assertion"), "{preview}");
    for mode in ["--replace", "--write"] {
        let failure = generalize(root, &["--all-tests", mode], 3);
        assert!(failure.contains("seed=0 input=(0, 0)"), "{failure}");
        assert_eq!(read(root, "tests/refund.rs"), source);
    }
}

#[test]
fn local_and_absolute_paths_aliases_and_distinct_contracts_keep_their_own_domains() {
    let dir = shop_with_contract(
        "#[hax_lib::requires(paid > 0)]\n#[hax_lib::ensures(|amount| amount <= paid)]",
    );
    let root = dir.path();
    let source = r#"mod shop {
    pub fn refund(paid:u8, requested:u8) -> u8 { paid.min(requested) }
}
mod local {
    #[hax_lib::requires(requested < 250)]
    #[hax_lib::ensures(|amount| amount <= requested)]
    pub fn refund(paid:u8, requested:u8) -> u8 { paid.min(requested) }
}
use ::shop::refund as external;
use ::shop as library;
use shop::refund as local_no_contract;
use self::local as different;
#[test] fn example_only() { assert_eq!(shop::refund(7, 9), 7); }
#[test] fn via_alias() { assert_eq!(local_no_contract(7, 9), 7); }
#[test] fn absolute() { assert_eq!(::shop::refund(7, 9), 7); }
#[test] fn external_alias() { assert_eq!(external(7, 9), 7); }
#[test] fn module_alias() { assert_eq!(library::refund(7, 9), 7); }
#[test] fn locally_contracted() { assert_eq!(different::refund(7, 9), 7); }
mod nested {
    use crate::local as shop;
    use shop::refund;
    #[test] fn nested_alias() { assert_eq!(refund(7, 9), 7); }
}
"#;
    put(root, "tests/refund.rs", source);
    let preview = generalize(root, &["--test", "refund"], 0);
    for name in ["example_only", "via_alias"] {
        let prefix = format!("function={name} ");
        assert!(
            preview
                .lines()
                .any(|l| l.contains(&prefix) && l.contains("action=suggest")),
            "{preview}"
        );
    }
    assert_eq!(preview.matches("action=convert").count(), 5, "{preview}");
    generalize(root, &["--all-tests", "--write"], 0);
    let written = read(root, "tests/refund.rs");
    for name in ["example_only", "via_alias"] {
        assert!(!written.contains(&format!("fn verificable_generalized_{name}(")));
    }
    for name in [
        "absolute",
        "external_alias",
        "module_alias",
        "locally_contracted",
        "nested_alias",
    ] {
        let test = written
            .split_once(&format!("fn verificable_generalized_{name}()"))
            .unwrap()
            .1
            .split_once("verificable generalize passed")
            .unwrap()
            .0;
        let local = matches!(name, "locally_contracted" | "nested_alias");
        assert_eq!(test.contains("paid > 0"), !local, "{test}");
        assert_eq!(test.contains("amount <= paid"), !local, "{test}");
        assert_eq!(test.contains("requested < 250"), local, "{test}");
        assert_eq!(test.contains("amount <= requested"), local, "{test}");
    }
    let output = cargo(root, &["--test", "refund"], 0);
    assert!(output.contains("12 passed"), "{output}");
}

#[test]
fn an_unknown_or_conditional_binding_must_not_fall_back_to_a_library_contract() {
    let dir = shop_with_contract("#[hax_lib::ensures(|amount| amount <= paid)]");
    let root = dir.path();
    let source = r#"
mod first {
    use some_unknown_dependency as shop;
    #[test] fn unresolved() { assert_eq!(shop::refund(7, 9), 7); }
}
mod second {
    #[cfg(feature = "x")] use other as shop;
    #[test] fn conditional() { assert_eq!(shop::refund(7, 9), 7); }
}
mod third {
    struct shop;
    impl shop { fn refund(paid:u8, _:u8) -> u8 {paid} }
    #[test] fn method() { assert_eq!(shop::refund(7, 9), 7); }
}
"#;
    put(root, "tests/refund.rs", source);
    for args in [&["--test", "refund"][..], &["--all-tests", "--replace"]] {
        let output = generalize(root, args, 0);
        assert!(!output.contains("action=convert"), "{output}");
    }
    assert_eq!(read(root, "tests/refund.rs"), source);
}

#[test]
fn opaque_item_macros_cannot_supply_names_that_borrow_an_external_contract() {
    let dir = shop_with_contract(
        "#[hax_lib::requires(paid > 0)]\n#[hax_lib::ensures(|amount| amount <= paid)]",
    );
    let root = dir.path();
    let shadow = r#"mod shop {
        pub fn refund(paid: u8, requested: u8) -> u8 {
            if paid == 0 { 1 } else { paid.min(requested) }
        }
    }"#;
    let direct = r#"
#[test] fn example_only() { assert_eq!(shop::refund(7, 9), 7); }
#[test] fn capped() {
    let paid = 10u8;
    let requested = 12u8;
    let amount = shop::refund(paid, requested);
    assert_eq!(amount, 10);
    assert!(amount <= paid);
}
"#;
    let included = format!("include!(\"support/mock.rs\");\n{direct}");
    let generated =
        format!("macro_rules! make_shop {{ () => {{ {shadow} }}; }}\nmake_shop!();\n{direct}");
    put(root, "tests/support/mock.rs", shadow);
    put(root, "tests/refund.rs", &included);
    put(root, "tests/made.rs", &generated);
    for args in [
        &["--test", "refund"][..],
        &["--all-tests"],
        &["--all-tests", "--write"],
        &["--replace", "--all-tests"],
    ] {
        let report = generalize(root, args, 0);
        assert!(
            report.contains("item macro") && report.contains("action=hold"),
            "{report}"
        );
        assert!(!report.contains("action=convert"), "{report}");
        assert_eq!(read(root, "tests/refund.rs"), included);
        assert_eq!(read(root, "tests/made.rs"), generated);
        assert_eq!(read(root, "tests/support/mock.rs"), shadow);
        assert!(!root.join("Cargo.lock").exists());
    }
}

#[test]
fn conditional_bindings_and_attributes_that_can_add_items_are_opaque() {
    let dir = shop_with_contract("#[hax_lib::ensures(|result| result <= paid)]");
    let root = dir.path();
    let source = r#"
mod conditional_module {
    #[cfg(feature="other")]
    mod shop { pub fn refund(paid:u8, _requested:u8)->u8 {paid} }
    #[test] fn local() { assert_eq!(shop::refund(7, 9), 7); }
}
mod conditional_macro {
    #[cfg_attr(feature="other", add_bindings)]
    struct Marker;
    #[test] fn unknown() { assert_eq!(shop::refund(7, 9), 7); }
}
mod conditional_alias {
    #[cfg(test)] use crate::unknown as shop;
    #[test] fn bound() { assert_eq!(shop::refund(7, 9), 7); }
}
mod custom_derive {
    #[derive(GeneratedBindings)]
    struct Model;
    #[test] fn manual() { assert_eq!(shop::refund(7, 9), 7); }
}
"#;
    put(root, "tests/scopes.rs", source);
    for args in [
        &["--test", "scopes"][..],
        &["--all-tests", "--replace"],
        &["--write", "--all-tests"],
    ] {
        let preview = generalize(root, args, 0);
        assert!(!preview.contains("action=convert"), "{preview}");
        assert_eq!(read(root, "tests/scopes.rs"), source);
    }
}

#[test]
fn explicit_globs_and_test_only_modules_do_not_lend_the_wrong_contract() {
    let dir = shop_with_contract(
        "#[hax_lib::requires(paid > 0)]\n#[hax_lib::ensures(|amount| amount <= paid)]",
    );
    let root = dir.path();
    let contracted = read(root, "src/lib.rs");
    let library = format!(
        r#"
{contracted}
pub mod shop {{
    pub fn refund(paid: u8, requested: u8) -> u8 {{
        if paid == 0 {{ 1 }} else {{ paid.min(requested) }}
    }}
}}
mod exports {{
    pub mod refunds {{
        pub fn refund(paid: u8, requested: u8) -> u8 {{ paid.min(requested) }}
    }}
}}
pub use exports::*;
#[cfg(test)]
pub mod refunds {{ {contracted} }}
"#
    );
    put(root, "src/lib.rs", &library);
    let source = r#"
use ::shop::*;
#[test] fn from_glob() { assert_eq!(shop::refund(7, 9), 7); }
#[test] fn from_library() { assert_eq!(::shop::refunds::refund(7, 9), 7); }
#[test] fn capped() {
    let paid = 7;
    let requested = 9;
    assert!(shop::refund(paid, requested) <= paid);
}
"#;
    put(root, "tests/scopes.rs", source);
    let preview = generalize(root, &["--test", "scopes"], 0);
    assert!(!preview.contains("hax_lib::ensures"), "{preview}");
    assert_eq!(preview.matches("action=convert").count(), 1, "{preview}");
    for mode in ["--write", "--replace"] {
        let failure = generalize(root, &["--all-tests", mode], 3);
        assert!(failure.contains("seed=0 input=(0, 0)"), "{failure}");
        assert_eq!(read(root, "tests/scopes.rs"), source);
    }
}
