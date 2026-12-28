use std::{fs, process::Command, time::Duration};
use verificable::{Error, Mode, Verifier, plan, scan, verification_mode};

const PERCENT: &str = r#"
struct Percent { value: u32 }
#[hax_lib::attributes]
impl Percent {
    #[hax_lib::ensures(|ok| ok == (self.value <= 100))]
    fn ok(&self) -> bool { self.value <= 100 }
    #[hax_lib::ensures(|r| r == self.value)]
    fn raw(&self) -> u32 { self.value }
}"#;

const REPLY: &str = r#"
struct Reply { ok: bool, code: u32 }
impl Reply { fn status(&self) -> u32 { self.code } }
"#;

#[test]
fn registration_diagnostics_guard_both_inputs_even_after_a_successful_scan() {
    let header = "fn count(n: u32) -> u32 {";
    let simple = format!("{header} n }}");
    let valid = scan(&simple, None).unwrap();
    assert!(
        valid
            .registered_header_changes(&simple, &[("count", header)])
            .is_empty()
    );

    let nested = format!("{}n{}", "(".repeat(2_000), ")".repeat(2_000));
    let deep = format!("{header} {nested} }}");
    assert!(verificable::check_source_limits(&deep).is_err());
    // The prefix matches but the supplied source isn't the one we scanned.
    for name in ["count", "deleted"] {
        assert!(
            !valid
                .registered_header_changes(&deep, &[(name, header)])
                .is_empty()
        );
    }
    let previous = format!("#[hax_lib::requires({nested})] {header}");
    assert!(
        !valid
            .registered_header_changes(&simple, &[("count", &previous)])
            .is_empty()
    );
}

#[test]
fn only_declarations_in_the_extraction_can_shadow_lean_names() {
    for (source, requested, conflict) in [
        (PERCENT, None, "Percent::ok"),
        (PERCENT, Some("Percent::ok"), "Percent::ok"),
        (REPLY, None, "Reply::ok"),
        (REPLY, Some("Reply::status"), "Reply::ok"),
    ] {
        let inventory = scan(source, requested).unwrap();
        assert!(
            inventory
                .blockers
                .iter()
                .any(|b| b.contains(conflict) && b.contains("Lean")),
            "{inventory:?}"
        );
        assert!(matches!(plan(source, requested), Err(Error::Input(_))));
    }
    assert_eq!(
        plan(PERCENT, Some("Percent::raw")).unwrap(),
        [("Percent::raw".into(), Mode::Contracts)]
    );
    let source = format!("{REPLY} fn get(n:u32)->u32 {{n}}");
    assert!(plan(&source, Some("get")).is_ok());
    // Merely declaring a type does not include it in a projection.
    let unused = "struct Reply { ok: bool } fn get(n:u32)->u32 { n }";
    assert_eq!(plan(unused, None).unwrap().len(), 1);
}

#[test]
fn dependency_fields_are_checked_and_binders_are_not_declarations() {
    let source = "enum Status { Received { fail: bool } }
        struct Entry { value: u32, state: Status }
        impl Entry { fn value(&self) -> u32 { self.value } }";
    assert!(matches!(plan(source, None), Err(Error::Input(why)) if why.contains("fail")));
    let free = "#[hax_lib::ensures(|ok| ok == fail)]
        fn is_ok(fail: bool) -> bool { let ok = fail; ok }
        #[cfg(test)] mod tests { fn ok() {} }";
    assert_eq!(verification_mode(free).unwrap(), Mode::Contracts);
    assert_eq!(plan(free, None).unwrap().len(), 1);
    let quota = include_str!("../demo/quota/quota.rs");
    assert_eq!(plan(quota, None).unwrap().len(), 2);
}

#[test]
fn free_functions_cannot_shadow_extractor_names_in_strict_or_selected_modes() {
    for id in [
        "ok",
        "fail",
        "panic",
        "cont",
        "done",
        "massert",
        "fail_",
        "read_discriminant",
        "lift",
        "get_target",
        "target_feature_enabled",
    ] {
        let src = format!("fn {id}(x:u8)->u8 {{x}} fn next(x:u8)->u8 {{x}}");
        assert!(matches!(verification_mode(&src), Err(Error::Input(why)) if why.contains(id)));
        assert!(matches!(plan(&src, None), Err(Error::Input(_))));
        assert!(matches!(plan(&src, Some(id)), Err(Error::Input(_))));
        assert_eq!(plan(&src, Some("next")).unwrap().len(), 1);
    }
}

fn refused(source: &str, conflict: &str) {
    match plan(source, None) {
        Err(Error::Input(why)) => assert!(why.contains(conflict), "{conflict}: {why}"),
        other => panic!("{conflict}: {other:?}"),
    }
}

#[test]
fn names_that_the_extraction_gives_to_functions_are_refused_only_there() {
    for id in ["pre", "post", "spec", "proof", "subject"] {
        let src = format!("fn {id}(x:u8)->u8 {{x}} fn next(x:u8)->u8 {{x}}");
        refused(&src, &format!("{id} conflicts with reserved Lean"));
        assert!(matches!(verification_mode(&src), Err(Error::Input(why)) if why.contains(id)));
        assert_eq!(plan(&src, Some("next")).unwrap().len(), 1);
        // Methods and fields get names of their own below the type.
        let src = format!(
            "struct Cell {{ {id}: u8 }}
             impl Cell {{ fn {id}(&self) -> u8 {{ self.{id} }} fn next(x:u8)->u8 {{x}} }}"
        );
        assert_eq!(plan(&src, None).unwrap().len(), 2, "{id}");
    }
}

#[test]
fn names_that_lean_declares_for_each_type_are_refused_there() {
    for id in ["mk", "rec"] {
        refused(
            &format!(
                "struct Cell {{ value: u8 }} impl Cell {{ fn {id}(&self) -> u8 {{ self.value }} }}"
            ),
            &format!("Cell::{id}"),
        );
        refused(
            &format!(
                "struct Cell {{ {id}: u8 }} impl Cell {{ fn get(&self) -> u8 {{ self.{id} }} }}"
            ),
            &format!("Cell::{id}"),
        );
        assert_eq!(
            plan(&format!("fn {id}(x:u8)->u8 {{x}}"), None)
                .unwrap()
                .len(),
            1
        );
    }
    let state = |variants: &str| {
        format!(
            "enum State {{ {variants} }} struct Cell {{ state: State, value: u8 }}
             impl Cell {{ fn get(&self) -> u8 {{ self.value }} }}"
        )
    };
    for id in ["rec", "core", "ok", "r#fail"] {
        refused(&state(&format!("Idle, {id}")), &format!("State::{id}"));
    }
    // A constructor has no projections for its fields.
    let free = state("Idle, Rec, mk, Core { mk: u8, rec: bool }");
    assert_eq!(plan(&free, None).unwrap().len(), 1);
}

#[test]
fn type_names_that_the_extraction_already_uses_are_refused() {
    let source = |id: &str| {
        format!("struct {id} {{ value: u8 }} impl {id} {{ fn get(&self) -> u8 {{ self.value }} }}")
    };
    for id in [
        "Unit",
        "True",
        "Array",
        "Bool",
        "Char",
        "ControlFlow",
        "Nat",
        "RustM",
        "Slice",
    ] {
        refused(&source(id), &format!("{id} conflicts with reserved Lean"));
        refused(
            &format!(
                "enum {id} {{ Idle }} struct Cell {{ state: {id}, value: u8 }}
                 impl Cell {{ fn get(&self) -> u8 {{ self.value }} }}"
            ),
            &format!("{id} conflicts with reserved Lean"),
        );
    }
    // These also exist in Lean, but the extraction never confuses them.
    for id in [
        "Error", "Int", "List", "Ok", "Option", "Prod", "Result", "Std", "U8",
    ] {
        assert_eq!(plan(&source(id), None).unwrap().len(), 1, "{id}");
    }
}

fn nested(n: usize) -> String {
    format!("{}x{}", "(".repeat(n), ")".repeat(n))
}

#[test]
fn excessive_syntax_is_rejected_on_the_default_cargo_test_stack() {
    let n = 4_096;
    let deep = nested(n);
    let denied = [
        format!("fn f(x:bool)->bool {{ {deep} }}"),
        format!("#[hax_lib::ensures(|ok| {deep})] fn f(x:bool)->bool {{ x }}"),
        format!("#[hax_lib::requires({deep})] fn f(x:bool)->bool {{ x }}"),
        format!("fn f(x:bool)->bool {{ {}x }}", "!".repeat(n)),
        format!("fn f(x:u32)->u32 {{ {}x }}", "x + ".repeat(n)),
        format!("fn f(x:bool)->bool {{ {}x }}", "x || ".repeat(n)),
        format!("fn f(x:bool)->bool {{ x{} }}", ".next()".repeat(n)),
        format!("fn f(x:bool)->bool {{ {}x }}", "return ".repeat(n)),
        format!("type T = {}u8{};", "Result<u8,".repeat(n), ">".repeat(n)),
        format!("type T = {}u8;", "&".repeat(96)),
        format!("type T = {}u8;", "*const ".repeat(96)),
        format!("type T = {}u8;", "fn() -> ".repeat(96)),
        format!("fn f(x:bool)->bool {{ {}x }}", "x = ".repeat(n)),
        format!("fn f(x:u32)->u32 {{ {}x }}", "x >> ".repeat(n)),
        format!("fn f(x:bool)->bool {{ {}x }}", "|a,b|".repeat(n)),
        format!(
            "fn f(x:u32)->u32 {{ {}x{} }}",
            "(".repeat(10),
            ("+x".repeat(100) + ")").repeat(10)
        ),
        format!("#!/usr/bin/env script /*\nfn f(x:bool)->bool {{ {deep} }}\n// */"),
        format!("fn f(x:bool)->bool {{ {}x }}", "if x {x} else ".repeat(n)),
    ];
    for source in denied {
        let sample = &source[..source.len().min(56)];
        assert!(
            matches!(scan(&source, None), Err(Error::Input(_))),
            "{sample}"
        );
        assert!(
            matches!(verification_mode(&source), Err(Error::Input(_))),
            "{sample}"
        );
    }
}

#[test]
fn comparisons_and_sibling_type_arguments_preserve_the_scan_inventory() {
    let checks = (0..20)
        .map(|i| format!("scores[{i}] <= 100"))
        .collect::<Vec<_>>()
        .join(" && ");
    let sizes = (1..=17)
        .map(|n| format!("core::mem::size_of::<[u8; {n}]>()"))
        .collect::<Vec<_>>()
        .join(" + ");
    for source in [
        format!("fn in_range(scores: &[u8; 20]) -> bool {{ {checks} }}"),
        format!("const BYTES: usize = {sizes};"),
    ] {
        let inventory = scan(&source, None).unwrap();
        assert_eq!(inventory.scope, verificable::Scope::Partial);
        assert_eq!(inventory.excluded.len(), 1);
        assert!(inventory.targets.is_empty());
    }
}

#[test]
fn punctuation_in_comments_and_literals_and_independent_items_is_harmless() {
    let noisy = "( [ { ! ! < /* ".repeat(500);
    let docs = "/// Lots of text, unmatched brackets [[[ and a quote \"\n".repeat(200);
    let source = format!(
        r####"
        {docs}
        #[doc = r###"{noisy}"###]
        // {noisy}
        /* outer /* {} */ */
        fn fine(x: bool) -> bool {{ !x }}
        #[cfg(test)] mod tests {{
            const TEXT: &str = "{noisy}";
            const RAW: &[u8] = br##"{noisy}"##;
            fn quoted<'a>(x: &'a str) -> char {{ '(' }}
        }}
    "####,
        "([{{{{!!".repeat(500)
    );
    assert_eq!(verification_mode(&source).unwrap(), Mode::PanicFreedom);
    assert_eq!(plan(&source, None).unwrap().len(), 1);
    let bounded = format!("fn f(x:bool)->bool {{ {}x }}", "x && ".repeat(30));
    assert_eq!(plan(&bounded, None).unwrap().len(), 1);
    let many = (0..150)
        .map(|n| format!("#[hax_lib::ensures(|ok| ok == x)] fn f{n}(x:u8) -> u8 {{ x }}\n"))
        .collect::<String>();
    assert_eq!(plan(&many, None).unwrap().len(), 150);
}

#[test]
fn cli_exits_two_before_creating_a_workspace_or_invoking_tools() {
    let root = tempfile::tempdir().unwrap();
    let input = root.path().join("subject.rs");
    let keep = root.path().join("proof");
    let deep = format!("fn f(x:bool)->bool {{ {} }}", nested(32_768));
    let unary = format!("fn f(x:bool)->bool {{ {}x }}", "!".repeat(8_192));
    for source in [PERCENT, REPLY, "fn ok(x:bool)->bool {x}", &deep, &unary] {
        fs::write(&input, source).unwrap();
        for args in [&["scan", "--json"][..], &[], &["--strict"]] {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
            cmd.env("PATH", "").args(args);
            let scan = args.first() == Some(&"scan");
            if !scan {
                cmd.arg("--keep").arg(&keep);
            }
            let output = cmd.arg(&input).output().unwrap();
            assert_eq!(output.status.code(), Some(2), "{args:?} {output:?}");
            if scan {
                let report: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
                assert_eq!(report["verified"], false);
                assert!(!report["blockers"].as_array().unwrap().is_empty());
            }
            assert!(!keep.exists());
        }
    }
    let v = Verifier {
        timeout: Duration::ZERO,
        keep: Some(keep.clone()),
        ..Verifier::default()
    };
    assert!(matches!(
        v.verify("fn ok(x:bool)->bool {x}"),
        Err(Error::Input(_))
    ));
    assert!(!keep.exists());
}
