use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, plan, scan, verification_mode};

const POST: &str = "#[hax_lib::ensures(|r| r == x)]";
const COUNT: &str = "pub fn count(x: u8) -> u8 { let mut i = 0u8; while i < x { i += 1; } i }";

// Stop before the first external tool, retaining the actual extraction input.
fn projection(src: &str, requested: Option<&str>) -> String {
    let scratch = verificable::Workspace::create(None).unwrap();
    let keep = scratch.dir().join("evidence");
    let verifier = Verifier {
        timeout: Duration::ZERO,
        keep: Some(keep.clone()),
        ..Verifier::default()
    };
    assert!(matches!(
        verifier.verify_selected(src, requested),
        Err(Error::Timeout("hax"))
    ));
    fs::read_to_string(keep.join("src/lib.rs")).unwrap()
}

#[test]
fn preserves_source_and_both_contracts_without_unrolling() {
    let annotated = format!(
        "\u{feff}// 🦀\r\n{POST} {COUNT}\r\n\
         #[hax_lib::requires(from <= end)]\r\n\
         #[hax_lib::ensures(|r| r == end)]\r\n\
         fn advance(from:u32,end:u32)->u32 {{ let mut n: u32 = from; while n < end {{ n += 1; }} n }}"
    );
    let inventory = scan(&annotated, None).unwrap();
    assert!(inventory.blockers.is_empty(), "{inventory:?}");
    assert_eq!(inventory.scope, Scope::File);
    assert_eq!(inventory.targets.len(), 2);
    assert!(inventory.targets[1].requires);
    assert_eq!(verification_mode(&annotated).unwrap(), Mode::Contracts);
    assert_eq!(projection(&annotated, None), annotated);
    assert_eq!(
        projection(&annotated, Some("count")),
        format!("{POST} {COUNT}\n")
    );
    assert_eq!(
        projection(COUNT, None),
        format!("#[hax_lib::ensures(|verificable_result| true)]\n{COUNT}")
    );
}

#[test]
fn supports_unsigned_counters_and_bounds_in_either_position() {
    for ty in ["u8", "u16", "u32", "u64"] {
        for (guard, update) in [("<", "+="), (">", "-=")] {
            for (args, start) in [
                (format!("bound:{ty}"), format!("0x5{ty}")),
                (format!("bound:{ty},seed:{ty}"), "seed".to_owned()),
                (format!("seed:{ty},bound:{ty}"), "seed".to_owned()),
            ] {
                let src = format!(
                    "fn walk({args})->{ty} {{ let mut pos: {ty} = {start}; \
                     while pos {guard} bound {{ pos {update} 1{ty}; }} pos }}"
                );
                assert_eq!(
                    plan(&src, None).unwrap(),
                    [("walk".into(), Mode::PanicFreedom)]
                );
            }
        }
    }
}

#[test]
fn rejects_other_control_flow_mutation_and_ambiguous_types() {
    for (original, replacement) in [
        ("mut i", "i"),
        ("mut i", "mut i: u16"),
        ("mut i", "ref mut i"),
        ("0u8", "0u32"),
        ("0u8", "256"),
        ("0u8", "x + 1"),
        ("0u8", "start"),
        ("0u8", "step()"),
        ("x: u8", "x: u16"),
        ("x: u8", "x: &u8"),
        ("x: u8", "x: &mut u8"),
        ("x: u8", "x:u8, x:u8"),
        ("x: u8", "x:u8, i:u8"),
        ("x: u8", "x:u8, extra:u8"),
        ("-> u8", "-> bool"),
        ("while", "'outer: while"),
        ("while", "#[cfg(unix)] while"),
        ("i < x", "i <= x"),
        ("i < x", "i != x"),
        ("i < x", "i < external"),
        ("i < x", "i < x && i < 12"),
        ("i += 1;", "i += 1; break;"),
        ("i += 1;", "i += 1; continue;"),
        ("i += 1;", "while i < x { i += 1; }"),
        ("i += 1;", "if i < x { i += 1; }"),
        ("i += 1;", "i += 1; i += 1;"),
        ("i += 1;", "x += 1;"),
        ("i += 1;", "i -= 1;"),
        ("i += 1;", "i += x;"),
        ("i += 1;", "i += 1u16;"),
        ("i += 1;", "i += 256;"),
        ("i += 1;", "#[cfg(unix)] i += 1;"),
        ("} i }", "} x }"),
    ] {
        let src = format!("{POST} {}", COUNT.replace(original, replacement));
        assert!(verification_mode(&src).is_err(), "{src}");
        assert!(plan(&src, None).is_err(), "{src}");
    }
}

#[test]
fn no_dropped_or_impossible_contracts_and_no_loop_as_a_leaf_helper() {
    for src in [
        format!("#[hax_lib::requires(x > 0)] {COUNT}"),
        format!("#[hax_lib::requires(x > 255)] {POST} {COUNT}"),
        format!("type u8 = u16; {POST} {COUNT}"),
        format!("const i:u8 = 0; {POST} {COUNT}"),
        format!("{POST} {COUNT} {POST} fn call(x:u8)->u8{{ count(x) }}"),
        format!("{POST} {COUNT} fn free(a:u8)->u8{{ a }}"),
    ] {
        assert!(plan(&src, None).is_err(), "{src}");
    }
}
