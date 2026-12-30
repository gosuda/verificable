use super::*;

fn contracted(root: &Path, requires: &str) {
    add_hax(root);
    put(
        root,
        "src/lib.rs",
        &format!(
            r#"
pub mod operations {{
    #[hax_lib::requires({requires})]
    #[hax_lib::ensures(|out| out == n + 1)]
    pub fn increment(n: u8) -> u8 {{ n + 1 }}
}}
"#
        ),
    );
    put(
        root,
        "tests/increment.rs",
        r#"use shop::operations::increment as bump;
#[test]
fn six() {
    assert_eq!(bump(6), 7);
}
"#,
    );
}

#[test]
fn independent_contract_supplies_the_rule_and_requires_limits_only_the_generated_calls() {
    let dir = package();
    let root = dir.path();
    contracted(root, "n < 255");
    let preview = generalize(root, &["--test", "increment"], 0);
    assert!(
        preview.contains("action=convert") && preview.contains("hax_lib::ensures"),
        "{preview}"
    );
    let before = read(root, "src/lib.rs");
    generalize(root, &["--all-tests", "--replace"], 0);
    let test = read(root, "tests/increment.rs");
    for part in [
        "fn six()",
        "assert_eq!(bump(6), 7)",
        "n < 255",
        "out == n + 1",
    ] {
        assert!(test.contains(part), "{test}");
    }
    assert_eq!(read(root, "src/lib.rs"), before);
    let exact = ["--test", "increment", "--", "--exact", "six"];
    assert!(cargo(root, &exact, 0).contains("1 passed"));
    put(
        root,
        "src/lib.rs",
        &before.replace("u8 { n + 1 }", "u8 { if n == 91 { n } else { n + 1 } }"),
    );
    let failure = cargo(root, &exact, 101);
    assert!(failure.contains("seed=0 input=(91,)"), "{failure}");
}

#[test]
fn one_admitted_case_is_not_a_generalization() {
    let dir = package();
    let root = dir.path();
    contracted(root, "n == 6");
    let before = read(root, "tests/increment.rs");
    let error = generalize(root, &["--all-tests", "--replace"], 3);
    assert!(
        error.contains("fewer than two distinct generated inputs"),
        "{error}"
    );
    assert_eq!(read(root, "tests/increment.rs"), before);
}

#[test]
fn an_independent_oracle_and_named_or_repeated_inputs_are_executable() {
    let dir = package();
    let root = dir.path();
    put(
        root,
        "tests/oracle.rs",
        r#"#![deny(warnings)]
use shop::refund;
fn reference(paid: u8, requested: u8) -> u8 {
    if paid < requested { paid } else { requested }
}
fn unchanged(x: i64) -> i64 { x }
fn byte(x: i8) -> i8 { x }
fn offset(x: isize) -> isize { x }
fn size(n: usize) -> usize { n }
fn mixed(x: i8, _: bool, _: u32, _: isize) -> i8 { x }
fn first(x: u8, _: u8) -> u8 { x }
fn second(_: u8, y: u8) -> u8 { y }
fn eight(_: u8, _: u8) -> u8 { 8 }
fn choose(flag: bool, a: u16, b: u16) -> u16 { if flag { a } else { b } }
fn negate(flag: bool) -> bool { !flag }
#[test] fn oracle() { assert_eq!(refund(9, 10), reference(9, 10)); }
#[test] fn repeated() { let x: u8 = 7; assert_eq!(refund(x, x), x); }
#[test] fn constant_arg() { let x = 7u8; assert!(x >= refund(x, 8)); }
#[test] fn both_bools() { let x = false; assert_eq!(negate(x), !x); }
#[test] fn signed() { let x = -1i64; assert_eq!(unchanged(x), x); }
#[test] fn signed_byte() { let x = -1i8; assert_eq!(byte(x), x); }
#[test] fn signed_word() { let x = -1isize; assert_eq!(offset(x), x); }
#[test] fn unsigned_word() { let x = 1usize; assert_eq!(size(x), x); }
#[test] fn four() { let x = -1i8; let a = true; let b = 7; let c = 8; assert_eq!(mixed(x, a, b, c), x); }
#[test] fn oracle_repeated() { let x = 7; assert_eq!(first(x, x), second(x, x)); }
#[test] fn oracle_fixed() { let x = 7; assert_eq!(second(x, 8), eight(x, 8)); }
#[test] fn flag() { let a = 1u16; let b = 3u16; let flag = true; assert_eq!(choose(flag, a, b), if flag {a} else {b}); }
"#,
    );
    let plan = generalize(root, &["--all-tests", "--write"], 0);
    assert_eq!(plan.matches("action=convert").count(), 12, "{plan}");
    assert!(
        plan.contains("comparison of refund and reference"),
        "{plan}"
    );
    let test = read(root, "tests/oracle.rs");
    assert!(
        test.contains("refund(__verificable_input.0, __verificable_input.0)"),
        "{test}"
    );
    assert!(test.contains("refund(__verificable_input.0, 8)"), "{test}");
    let output = cargo(root, &["--test", "oracle"], 0);
    for value in [
        "i8::MIN..=i8::MAX",
        "usize::MAX",
        "isize::MIN",
        "isize::MAX",
        // Check both widths even on a 64-bit host. The signed draw changes
        // sign when only its low 32 bits are kept.
        "6509261607894328391u64).unwrap_or(3768656967usize)",
        "-3254630803947164196i64).unwrap_or(263155164isize)",
    ] {
        assert!(test.contains(value), "{value}");
    }
    for forbidden in [" as ", ".unwrap()", ".expect(", "#[allow(", "#[expect("] {
        assert!(!test.contains(forbidden), "{forbidden}");
    }
    assert!(output.contains("24 passed"), "{output}");
}

#[test]
fn byte_pairs_keep_their_order_and_only_exact_legacy_siblings_merge() {
    fn inputs(test: &str) -> &str {
        let (_, body) = test.split_once("for __verificable_input in ").unwrap();
        body.split_once(" {\n").unwrap().0
    }

    let dir = package();
    let root = dir.path();
    let file = "tests/refund.rs";
    put(root, file, REFUND);
    generalize(root, &["--all-tests", "--write"], 0);
    let written = read(root, file);
    let (sweep, _) = inputs(&written).split_once(".chain([").unwrap();
    let legacy = written.replace(
        "#[rustfmt::skip]\n",
        "#[rustfmt::skip]\n#[doc = \"Generated by cargo verificable generalize v1 write capped\"]\n",
    ).replace(
        "    const _: &::std::primitive::str = \"verificable generalize v2 write capped\";",
        "    // Deterministic property cases (seed 0).",
    ).replacen(
        sweep,
        "(0u32..256).map(|n| ((n & 15) as u8, ((n >> 4) & 15) as u8,))",
        1,
    );
    assert_ne!(written, legacy);
    let edited = legacy.replace("10u8, 66u8", "10u8, 65u8");
    assert_ne!(edited, legacy);
    put(root, file, &edited);
    for mode in ["--write", "--replace"] {
        assert!(generalize(root, &["--all-tests", mode], 2).contains("conflict"));
        assert_eq!(read(root, file), edited);
    }
    put(root, file, &legacy);
    assert!(generalize(root, &["--all-tests", "--write"], 0).contains("No changes needed"));
    assert_eq!(read(root, file), legacy);
    assert!(generalize(root, &["--all-tests", "--replace"], 0).contains("action=merge"));
    let merged = read(root, file);
    assert!(!merged.contains(" as ") && !merged.contains("fn verificable_generalized_"));
    assert!(merged.contains("assert_eq!(amount, 10)"));
    let pairs = inputs(&merged);
    assert_eq!(pairs, inputs(&written));
    put(
        root,
        "tests/order.rs",
        &format!(
            r#"
#[test]
fn order() {{
    let mut pairs = {pairs};
    let grid = (0u8..16).flat_map(|b| (0u8..16).map(move |a| (a, b)));
    assert!(pairs.by_ref().take(256).eq(grid));
    assert_eq!(pairs.by_ref().take(7).collect::<Vec<_>>(),
        [(0, 0), (255, 255), (1, 1), (254, 254), (0, 255), (255, 0), (10, 66)]);
    assert_eq!(pairs.count(), 25);
}}
"#
        ),
    );
    assert!(cargo(root, &["--test", "order"], 0).contains("1 passed"));
}

#[test]
fn crlf_unicode_and_trailing_comments_survive_write_then_replace() {
    let dir = package();
    let root = dir.path();
    let source = "\u{feff}// 한글\nuse shop::refund;\n#[test]\nfn cap() {\n    let n = 13u8;\n    assert!(refund(n, 15) <= n, \"확인\");\n} // keep here\n\nconst _: &str = \"untouched\";\n".replace('\n', "\r\n");
    put(root, "tests/utf.rs", &source);
    generalize(root, &["--write", "--all-tests"], 0);
    let addition = read(root, "tests/utf.rs");
    assert!(addition.contains("} // keep here\r\n"));
    assert!(!addition.replace("\r\n", "").contains('\n'));
    generalize(root, &["--replace", "--all-tests"], 0);
    let converted = read(root, "tests/utf.rs");
    assert!(converted.starts_with("\u{feff}// 한글\r\nuse shop::refund;\r\n"));
    assert!(converted.contains("assert!(refund(n, 15) <= n, \"확인\");"));
    assert!(
        converted.ends_with("} // keep here\r\n\r\nconst _: &str = \"untouched\";\r\n"),
        "{converted}"
    );
    assert!(!converted.replace("\r\n", "").contains('\n'));
}

#[test]
fn every_explicit_bound_is_checked_on_generated_inputs() {
    let dir = package();
    let root = dir.path();
    // The first bound holds for all inputs, and both hold for the example.
    put(
        root,
        "src/lib.rs",
        "pub fn refund(paid: u8, _requested: u8) -> u8 { paid }",
    );
    let source = r#"use shop::refund;
#[test]
fn capped() {
    let paid = 10u8;
    let requested = 12u8;
    let amount = refund(paid, requested);
    assert_eq!(amount, 10);
    assert!(amount <= paid);
    assert!(amount <= requested);
}
"#;
    put(root, "tests/refund.rs", source);
    assert!(cargo(root, &["--test", "refund"], 0).contains("1 passed"));
    let failure = generalize(root, &["--all-tests", "--replace"], 3);
    assert!(failure.contains("input=(1, 0)"), "{failure}");
    assert_eq!(read(root, "tests/refund.rs"), source);
}

#[test]
fn comments_and_failure_messages_are_not_calls_to_the_network_or_threads() {
    let dir = package();
    let root = dir.path();
    let source = r#"#[test]
fn cap() {
    // A regression before passing the refund to std::thread::spawn().
    let n = 42;
    assert!(shop::refund(n, 8) <= n, "before calling TcpStream::connect");
}
"#;
    put(root, "tests/refund.rs", source);
    let preview = generalize(root, &[], 0);
    assert!(preview.contains("action=convert"), "{preview}");
}

#[test]
fn arbitrary_setup_and_shadowed_assertions_do_not_become_properties() {
    let dir = package();
    let root = dir.path();
    let source = r#"macro_rules! assert_eq { ($a:expr, $b:expr) => { panic!("not equality") }; }
#[test] fn shadowed() { let x = 1u8; assert_eq!(shop::refund(x, x), x); }
#[test] fn arbitrary() { let x = 10; arbitrary_code(); assert!(shop::refund(x, 9) <= x); }
"#;
    put(root, "tests/refund.rs", source);
    let preview = generalize(root, &[], 0);
    assert!(!preview.contains("action=convert"), "{preview}");
}

#[test]
fn a_named_expected_expression_must_refer_to_the_input() {
    let dir = package();
    let root = dir.path();
    put(
        root,
        "src/lib.rs",
        r#"pub fn refund(paid: u8, requested: u8) -> u8 {
    let amount = if paid < requested { paid } else { requested };
    amount
}
"#,
    );
    put(
        root,
        "tests/named.rs",
        r#"use shop::refund;
#[test] fn computed() {
    let paid = 10u8;
    let requested = 12u8;
    let expected = paid.min(requested);
    let actual = refund(paid, requested);
    assert_eq!(actual, expected);
}
#[test] fn unrelated() {
    let paid = 10u8;
    let request = 12u8;
    let fee = 5u8;
    let expected = fee * 2;
    assert_eq!(refund(paid, request), expected);
}
"#,
    );
    let report = generalize(root, &["--all-tests", "--write"], 0);
    assert_eq!(report.matches("action=convert").count(), 1, "{report}");
    let source = read(root, "tests/named.rs");
    assert!(source.contains("fn verificable_generalized_computed"));
    assert!(!source.contains("fn verificable_generalized_unrelated"));
    put(
        root,
        "src/lib.rs",
        "pub fn refund(paid: u8, _: u8) -> u8 { paid }",
    );
    let output = cargo(root, &["--test", "named"], 101);
    assert!(
        output.contains("input=(1, 0)") && output.contains("2 passed"),
        "{output}"
    );
}

#[test]
fn requires_sees_the_complete_call_including_fixed_and_repeated_arguments() {
    let dir = package();
    let root = dir.path();
    add_hax(root);
    let library = r#"#[hax_lib::requires(x <= bound)]
pub fn bounded(x: u8, bound: u8) -> u8 { if x > bound { 0 } else { x } }
"#;
    put(root, "src/lib.rs", library);
    put(
        root,
        "tests/bounded.rs",
        r#"use shop::bounded;
#[test] fn fixed() { let x = 7; assert_eq!(bounded(x, 8), x); }
#[test] fn repeated() { let x = 7; assert_eq!(bounded(x, x), x); }
"#,
    );
    let plan = generalize(root, &["--all-tests", "--replace"], 0);
    assert_eq!(plan.matches("action=convert").count(), 2, "{plan}");
    let exact = ["--test", "bounded", "--", "--exact", "fixed", "repeated"];
    assert!(cargo(root, &exact, 0).contains("2 passed"));
    put(
        root,
        "src/lib.rs",
        &library.replace("if x > bound", "if x > bound || x == 6"),
    );
    let failed = cargo(root, &exact, 101);
    for name in ["fixed", "repeated"] {
        assert!(
            failed.contains(&format!("generalize {name} seed=0 input=(6,)")),
            "{failed}"
        );
    }
}
