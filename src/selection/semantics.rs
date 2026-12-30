//! Exercise the interpreter at the boundary where selection hands the
//! temporary extraction copy and the untouched file to verification.
use super::{Selection, select};
use crate::{Error, correspondence::script, input};
use std::borrow::Cow;

fn selected<'a>(source: &'a str, name: Option<&str>) -> Selection<'a> {
    let plan = select(source, name).unwrap();
    plan.graph.validate().unwrap();
    plan
}

fn render(source: &str, plan: &Selection<'_>) -> String {
    script(source, &plan.input, &plan.graph.targets).unwrap()
}

#[test]
fn a_changed_extraction_copy_cannot_change_the_expected_function_or_contracts() {
    let src = "#[hax_lib::requires(x < 30)] #[hax_lib::ensures(|r| r > x)]
               fn inc(x: u8) -> u8 { x + 1 }";
    let strict = input::parse(src).unwrap();
    let expected = script(src, &strict, &[]).unwrap();
    for (old, new, part) in [
        ("x + 1", "x - 1", "body"),
        ("x < 30", "x < 20", "pre"),
        ("r > x", "r < x", "post"),
    ] {
        let copy = src.replace(old, new);
        for name in [None, Some("inc")] {
            let plan = selected(&copy, name);
            assert_eq!(render(src, &plan), expected);
            let changed = render(&copy, &plan);
            assert_ne!(changed, expected, "{part}");
            assert!(changed.contains(&format!("theorem «inc».{part}_eq")));
        }
    }
}

#[test]
fn missing_or_inconsistent_contracts_and_targets_cannot_produce_evidence() {
    let src = "#[hax_lib::requires(x > 0)] #[hax_lib::ensures(|r| r == x)]
               fn read(x: u8) -> u8 { x }";
    let mut plan = selected(src, None);
    for wrong in [
        src.replace("read(", "write("),
        src.replace("#[hax_lib::requires(x > 0)]", ""),
        src.replace("#[hax_lib::ensures(|r| r == x)]", ""),
        src.replace("{ x }", "{ external(x) }"),
        src.repeat(2),
    ] {
        assert!(matches!(
            script(&wrong, &plan.input, &plan.graph.targets),
            Err(Error::Evidence(_))
        ));
    }
    plan.input.targets[0].arity += 1;
    assert!(script(src, &plan.input, &plan.graph.targets).is_err());
}

#[test]
fn boolean_normalization_still_compares_against_the_original_equality() {
    let src = "#[hax_lib::ensures(|r| (r < 1) == b)]
               fn bit(b: bool) -> u8 { if b { 0 } else { 1 } }
               #[hax_lib::ensures(|r| r == x)]
               fn other(x: u8) -> u8 { x }";
    let plan = selected(src, Some("bit"));
    assert!(plan.graph.targets[0].normalized_postcondition);
    assert!(!plan.input.source.contains("(r < 1) == b"));
    let lean = render(src, &plan);
    assert!(lean.contains("decide ((decide (p0 < n0)) = v0)"));
    assert!(!lean.contains("«other».body"));
}

#[test]
fn literal_width_inference_flows_back_through_locals_and_uses_the_rust_fallback() {
    for (expr, suffix, add) in [
        ("y == x", "u64", "Source.add (w := .U64)"),
        ("y == 3", "i32", "Source.Signed.add (w := .I32)"),
        ("y == 3usize", "usize", "Source.add (w := .Usize)"),
        ("y == 3isize", "isize", "Source.Signed.add (w := .Isize)"),
    ] {
        let src = format!("fn f(x:u64)->bool {{ let a = 1; let y = a + 2; {expr} }}");
        let lean = render(&src, &selected(&src, None));
        for n in [1, 2] {
            assert!(lean.contains(&format!("{n}#{suffix}")));
        }
        assert!(lean.contains(add));
    }
}

#[test]
fn a_bitwise_complement_is_pure_even_when_the_extraction_lifts_it() {
    let src = "fn word(x:u16)->u16 { !!x }
               fn flag(x:bool)->bool { !x }
               fn mask(p:bool,x:u8)->u8 { let m = !7; if p { m } else { x } }";
    let lean = render(src, &selected(src, None));
    assert!(lean.contains("Verificable.Source.complement (Verificable.Source.complement v0)"));
    assert!(lean.contains("Bool.not v0"));
    assert!(lean.contains("let n0 := 7#u8"));
    assert!(lean.contains("Verificable.Source.complement (w := .U8)"));
}

#[test]
fn short_circuiting_does_not_hoist_a_fallible_operand() {
    for (op, branch) in [("&&", "then ("), ("||", "else (")] {
        let src = format!("fn f(x:u8,b:bool)->bool {{ b {op} 10 / x > 0 }}");
        let lean = render(&src, &selected(&src, None));
        assert!(lean.contains(&format!(
            "{branch}Aeneas.Std.bind (Verificable.Source.quotient"
        )));
        assert!(lean.contains("theorem «f».body_eq : _root_.subject.f = «f».body"));
    }
}

#[test]
fn repeated_checked_operations_stay_in_their_original_branches() {
    let src = "#[hax_lib::requires(x < 255)] #[hax_lib::ensures(|ok| ok)]
               fn step(x: u8, candidate: u8) -> bool {
                   !(candidate > x && candidate <= x + 1) || candidate == x + 1
               }";
    let lean = render(src, &selected(src, None));
    let body = lean.split_once("def «step».body").unwrap().1;
    assert_eq!(body.matches("Verificable.Source.add v0").count(), 2);
    assert!(body.contains("then (Aeneas.Std.bind (Verificable.Source.add v0"));
    assert!(body.contains("else (Aeneas.Std.bind (Verificable.Source.add v0"));
}

#[test]
fn an_inner_binding_expires_before_a_later_operand() {
    let src = "fn f(x:u8,y:u8)->u8 { let z = { let x = y; x }; z - x }";
    let lean = render(src, &selected(src, None));
    assert!(lean.contains("let t0 := v1;"));
    assert!(lean.contains("let t1 := t0;"));
    assert!(lean.contains("Verificable.Source.sub t1 v0"));
}

#[test]
fn callers_use_the_independently_related_helper_in_source_argument_order() {
    let src = "fn relay(x:u8,y:u8)->u8 { choose(y,x) }
               fn same(x:u8)->u8 { choose(x,x) }
               fn choose(x:u8,y:u8)->u8 { if x == 0 { y } else { x } }";
    let mut plan = selected(src, None);
    let lean = render(src, &plan);
    assert!(lean.find("def «choose».body").unwrap() < lean.find("def «relay».body").unwrap());
    for args in ["v1 v0", "v0 v0"] {
        assert!(lean.contains(&format!("_root_.Verificable.Source.«choose».body {args}")));
    }
    plan.input.direct_calls.get_mut("relay").unwrap()[0]
        .forwarding
        .as_mut()
        .unwrap()
        .reverse();
    assert!(script(src, &plan.input, &plan.graph.targets).is_err());
}

#[test]
fn nested_calls_use_the_original_arguments_results_and_assumptions() {
    let src = "#[hax_lib::requires(x < 11)]
               #[hax_lib::ensures(|r| r == x)]
               fn relay(x:u8,y:u8)->u8 { if x < 10 { choose(x,y) } else { x } }
               #[hax_lib::requires(a < 10)]
               #[hax_lib::ensures(|r| r == a)]
               fn choose(a:u8,b:u8)->u8 { a }";
    let expected = render(src, &selected(src, Some("relay")));
    assert!(expected.contains("«choose».body v0 v1"));
    for (old, new) in [
        ("choose(x,y)", "choose(y,x)"),
        ("else { x }", "else { y }"),
        ("x < 11", "x < 10"),
        ("a < 10", "a < 11"),
        ("r == x", "r == y"),
    ] {
        let copy = src.replace(old, new);
        let plan = selected(&copy, Some("relay"));
        // Every byte offset and the call graph still match. They must
        // never supply the semantics of an argument or the input domain.
        assert_eq!(render(src, &plan), expected);
        assert_ne!(render(&copy, &plan), expected);
    }
}

#[test]
fn the_extracted_wrapper_does_not_determine_final_state_or_field_order() {
    let src = include_str!("../../cases/account.rs");
    let mut plan = selected(src, Some("Account::set"));
    let expected = render(src, &plan);
    plan.input.source = Cow::Borrowed("");
    assert_eq!(render(src, &plan), expected);
    assert!(expected.contains("RustM.ok (t0, v2, v1)"));
    assert!(expected.contains("p0.2.1 = v2"));
    assert!(expected.contains("p0.2.2 = v1"));
    assert_ne!(
        render(
            &src.replace("let old = self.balance", "let old = self.id"),
            &plan
        ),
        expected
    );
}

#[test]
fn the_original_loop_includes_its_guard_and_checked_update_independently_of_the_plan() {
    let src = "fn descend(lo:u8,hi:u8)->u8 {
        let mut i = hi; while i > lo { i -= 1; } i }";
    let plan = selected(src, None);
    let expected = render(src, &plan);
    assert!(expected.contains("Aeneas.Std.loop (fun cursor"));
    assert!(expected.contains("cursor > v0"));
    assert!(expected.contains("Verificable.Source.sub cursor"));
    for changed in [
        src.replace("i > lo", "i < lo"),
        src.replace("i -= 1", "i += 1"),
        src.replace("i = hi", "i = lo"),
    ] {
        assert_ne!(render(&changed, &plan), expected);
    }
}
