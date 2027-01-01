use super::*;
use crate::{Mode, correspondence, input};

fn generate(source: &str) -> Generated {
    let input = input::parse(source).unwrap();
    correspondence::generate(source, &input, &[]).unwrap()
}

#[test]
fn binders_and_literals_come_from_the_unmodified_source() {
    let original = include_str!("../../../cases/packet.rs");
    let generated = generate(original);
    assert_eq!(generated.names, ["increment", "valid_length"]);
    let parts = generated
        .source
        .split("namespace Verificable.Semantics.Subjects.")
        .skip(1)
        .collect::<Vec<_>>();
    assert_eq!(parts.len(), 2);
    assert!(parts[0].contains("(.bin .lt (.uint v0) (.uint (literal .U8 255 rfl)))"));
    assert!(parts[0].contains("(.bin .eq (.uint ret) (.bin .add (.uint v0)"));
    assert!(parts[1].contains("(.bin .beq (.bool ret) (.and"));
    assert!(!parts[1].contains("def pre "));
    for (name, part, lhs) in [
        ("increment", "body", "increment» v0"),
        ("increment", "pre", "increment».pre v0"),
        ("increment", "post", "increment».post v0 ret"),
        ("valid_length", "body", "valid_length» v0"),
        ("valid_length", "post", "valid_length».post v0 ret"),
    ] {
        let module = if name == "increment" {
            parts[0]
        } else {
            parts[1]
        };
        assert!(module.contains(&format!("theorem {part}_compile ")));
        assert!(module.contains(&format!("theorem {part}_iff ")));
        assert!(module.contains(&format!("↔ _root_.subject.«{lhs} = o.toRustM")));
    }
    let changed = generate(&original.replace("x < 255", "x < 254"));
    assert!(changed.source.contains("(literal .U8 254 rfl)"));
    assert!(!changed.source.contains("(literal .U8 255 rfl)"));
    assert_eq!(changed.audit, generated.audit);
}

#[test]
fn a_plain_body_checks_panic_freedom_without_inventing_a_guard() {
    let generated = generate("fn negate(flag:bool)->bool { !flag }");
    assert_eq!(generated.names, ["negate"]);
    assert!(generated.source.contains("(.not (.bool v0))"));
    assert!(
        generated
            .audit
            .contains("apply transfer (.bool true) (body v0)")
    );
    assert!(!generated.source.contains("theorem pre_iff"));
    assert!(
        generated
            .audit
            .contains("run_cmd Verificable.auditSemantics `subject.negate 1 false")
    );
}

#[test]
fn different_scopes_and_result_binders_stay_distinct() {
    let generated = generate("#[hax_lib::ensures(|v| v == y)] fn swap(v:u16, y:u16)->u16{y}");
    assert!(
        generated
            .source
            .contains("(.bin .eq (.uint ret) (.uint v1))")
    );
    assert!(generated.audit.contains("Eval (post v0 v1 r) (.ok true)"));
}

#[test]
fn all_supported_widths_and_checked_operators_have_distinct_constructors() {
    for bits in [8, 16, 32, 64] {
        for (op, name, predicate) in [
            ("+", "add", false),
            ("-", "sub", false),
            ("*", "mul", false),
            ("/", "div", false),
            ("%", "rem", false),
            ("==", "eq", true),
            ("!=", "ne", true),
            ("<", "lt", true),
            ("<=", "le", true),
            (">", "gt", true),
            (">=", "ge", true),
        ] {
            let arg = format!("u{bits}");
            let output = if predicate { "bool" } else { &arg };
            let source = format!("fn f(x:{arg}, y:{arg})->{output}{{ x {op} y }}");
            let generated = generate(&source);
            assert!(
                generated
                    .source
                    .contains(&format!("(.bin .{name} (.uint v0) (.uint v1))"))
            );
        }
    }
}

#[test]
fn unanchored_numerals_and_mixed_widths_do_not_gain_a_semantic_claim() {
    let input = input::parse("fn f(x:u8)->bool{x==0}").unwrap();
    for source in [
        "fn f(x:u8)->bool{2-3 < 1}",
        "fn f(x:u8)->bool{x < 256}",
        "fn f(x:u8)->bool{x < 1u16}",
        "fn f(x:u8)->u16{0}",
        "fn f(x:u8)->u8{let y = x; y}",
        "fn f(x:u8)->u8{x.min(2)}",
        "fn f(x:u8)->u8{other(x)}",
    ] {
        let function = syn::parse_str(source).unwrap();
        assert!(
            Function::read(&function, &input.targets[0], Mode::PanicFreedom).is_none(),
            "{source}"
        );
    }
    let generated = generate("fn f(x:u8)->u8{let y = x; y}");
    assert!(generated.names.is_empty() && generated.audit.is_empty());
    assert!(!generated.source.contains("Verificable.Semantics"));
    assert!(generated.source.contains("theorem «f».body_eq"));
}

#[test]
fn audited_records_are_exact_and_scoped() {
    let names = vec!["first".into(), "next".into()];
    let a = "VERIFICABLE SEMANTICS subject.first";
    let b = "VERIFICABLE SEMANTICS subject.next";
    audited(
        &names,
        &format!("VERIFICABLE SPEC subject.first\n{a}\n{b}\n"),
    )
    .unwrap();
    audited(&[], "").unwrap();
    for evidence in [
        String::new(),
        a.to_owned(),
        format!("{a}\n{a}\n{b}"),
        format!("{b}\n{a}"),
        format!("{a}\n{b} trailing"),
        format!("{a}\n {b}"),
        format!("{a}\n{b}\nVERIFICABLE SEMANTICS subject.extra"),
    ] {
        assert!(matches!(
            audited(&names, &evidence),
            Err(Error::Evidence(_))
        ));
    }
    assert!(audited(&[], a).is_err());
}
