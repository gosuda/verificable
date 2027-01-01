use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, Workspace, plan, scan, scan_with_calls};

#[path = "minmax/price.rs"]
mod price;

const PRICE: &str = include_str!("minmax/price.rs");
const OVERFLOWS: &str = include_str!("minmax/overflows.rs");

#[test]
fn the_leaf_and_each_caller_match_an_independent_branch_on_every_byte() {
    for n in 0..=u8::MAX {
        let expected = if n > 10 { 10 } else { n };
        for value in [price::cap(n), price::price(n), price::quote(n)] {
            assert!(value <= 10);
            assert_eq!(value, expected, "n={n}");
        }
    }
}

#[test]
fn the_leaf_stays_intact_and_the_graph_contains_only_free_function_edges() {
    let plain = "pub fn cap(n: u8) -> u8 { n.min(10) }
pub fn price(n: u8) -> u8 { cap(n) }
pub fn quote(n: u8) -> u8 { price(n) }";
    for (source, mode) in [(plain, Mode::PanicFreedom), (PRICE, Mode::Contracts)] {
        let graph = scan_with_calls(source, Some("quote")).unwrap();
        assert!(graph.blockers.is_empty(), "{graph:?}");
        assert_eq!(graph.scope, Scope::Function);
        assert_eq!(graph.calls.len(), 2);
        assert_eq!(graph.calls["price"][0].callee, "cap");
        assert_eq!(graph.calls["quote"][0].callee, "price");
        assert_eq!(plan(source, Some("cap")).unwrap(), [("cap".into(), mode)]);
        assert_eq!(
            plan(source, Some("quote")).unwrap(),
            ["cap", "price", "quote"].map(|name| (name.into(), mode))
        );
        let temp = Workspace::create(None).unwrap();
        let keep = temp.dir().join("proof");
        let result = Verifier {
            keep: Some(keep.clone()),
            timeout: Duration::ZERO,
            ..Verifier::default()
        }
        .verify_selected(source, None);
        assert!(matches!(result, Err(Error::Timeout("hax"))), "{result:?}");
        let copy = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
        assert_eq!(
            copy.replace("#[hax_lib::ensures(|verificable_result| true)]\n", ""),
            source
        );
        let unsupported = source.replace("n.min(10)", "n.clamp(0, 10)");
        let blocked = scan_with_calls(&unsupported, Some("quote")).unwrap();
        assert!(!blocked.blockers.is_empty());
        assert!(blocked.calls.is_empty());
        assert!(blocked.targets.is_empty());
        assert!(blocked.excluded.iter().any(|t| t.name == "cap"));
    }
}

fn excluded(source: &str) {
    let inventory = scan(source, Some("cap")).unwrap();
    assert!(!inventory.blockers.is_empty(), "{source}: {inventory:?}");
    assert!(inventory.targets.is_empty(), "{source}: {inventory:?}");
    assert!(
        inventory
            .excluded
            .iter()
            .any(|t| t.name == "cap" && !t.reason.is_empty())
    );
}

#[test]
fn the_whole_source_must_rule_out_other_methods_before_selecting_a_leaf() {
    for item in [
        "use external::Different;",
        "use external::Different as _;",
        "use external::*;",
        "use core::cmp::Ord;",
        "type u8 = Custom;",
        "trait Different { fn min(self, _: u8) -> u8; }",
        "trait Different { fn max(self, _: u8) -> u8; } impl Different for u8 { fn max(self, _:u8)->u8 { 3 } }",
        "mod nested;",
        "generate_methods!();",
        "#[cfg(any())] use hidden::Different;",
    ] {
        let source = format!("{item}\n{PRICE}");
        excluded(&source);
        assert!(plan(&source, Some("quote")).is_err());
    }
    for item in [
        "struct Price(u8); impl Price { fn min(self,n:u8)->u8{n} } fn cap(n:Price)->u8{n.min(10)}",
        "fn cap(n:&u8)->u8{n.min(10)}",
        "fn cap(n:u8,m:u16)->u8{n.min(m)}",
        "fn cap(n:u8)->u16{n.min(10)}",
        "fn cap(n:bool)->bool{n.max(false)}",
        "fn cap<T:Ord>(n:T,m:T)->T{n.min(m)}",
        "fn cap(n:usize)->usize{n.min(10)}",
        "fn cap(n:u8)->u8{use external::Different; n.min(10)}",
        "fn cap(n:u8)->u8{let n = false; n.min(10)}",
        "fn cap(n:u8)->u8{let t = 10; t.min(n)}",
        "fn cap(n:u8)->u8{let mut t = n; t = 0; t.max(n)}",
        "fn cap(n:u8)->u8{let t = 10u16; n.min(t)}",
        "fn cap(n:u8)->u8{if n > 0 { n.min(10) } else { 0 }}",
        "#[hax_lib::requires(n > 0)] #[hax_lib::ensures(|r| true)] fn cap(n:i8)->i8{n.min(10)}",
        "#[hax_lib::ensures(|r| r == n.min(10))] fn cap(n:u8)->u8{n.min(10)}",
        "#[hax_lib::requires(n.max(0) > 1)] #[hax_lib::ensures(|r| true)] fn cap(n:u8)->u8{n.min(10)}",
    ] {
        excluded(item);
    }
}

#[test]
fn unsupported_operands_cannot_enter_as_primitive_integer_calls() {
    for expr in [
        "n.min()",
        "n.min(1, 2)",
        "n.min::<u8>(10)",
        "n.max(true)",
        "n.max(10u16)",
        "n.min(-1)",
        "n.min(256)",
        "n.min(255 + 1u16)",
        "n.min(10.0)",
        "n.min(unknown)",
        "n.min(#[cfg(any())] 1)",
        "n.min(n as u8)",
        "n.max(foo())",
        "n.min(unsafe { n })",
        "n.min(n.wrapping_add(1))",
        "10.min(n)",
        "(1 + 2).max(n)",
        "n.clamp(0,10)",
        "n.min({ let t = n; t })",
        "n.min(n.max(3u16))",
        "(-1i8).min(n)",
        "Ord::min(n, 10)",
        "std::cmp::max(n, 10)",
        "n.min({ panic!() })",
    ] {
        excluded(&format!("fn cap(n:u8)->u8{{{expr}}}"));
    }
    for expr in ["n.min(-129)", "n.max(128)", "n.max(-1u8)", "n.min(-n)"] {
        excluded(&format!("fn cap(n:i8)->i8{{{expr}}}"));
    }
}

#[test]
fn the_extended_signature_only_applies_to_supported_integer_methods() {
    for ty in ["u8", "u16", "u32", "u64", "i8"] {
        for expr in [
            "a.max(b)",
            "(a + 1).min(b - 1)",
            "a.min(b).max(a)",
            "a.max(a)",
        ] {
            let source = format!("fn cap(a:{ty},b:{ty})->{ty}{{{expr}}}");
            assert_eq!(
                plan(&source, None).unwrap(),
                [("cap".into(), Mode::PanicFreedom)]
            );
        }
    }
    for body in [
        "10u8.min(n)",
        "let m = 10u8; m.max(n)",
        "let n = n + 1; n.min(42)",
        "n.max(1 + 2)",
    ] {
        let source = format!("fn cap(n:u8)->u8{{{body}}}");
        assert_eq!(
            plan(&source, None).unwrap(),
            [("cap".into(), Mode::PanicFreedom)]
        );
    }
    for src in [
        "fn cap(n:i8)->i8{n}",
        "fn cap(n:i32)->i32{n + 1}",
        "fn cap(n:i32)->i32{n.min(200)}",
    ] {
        excluded(src);
    }
}

#[path = "minmax/operands.rs"]
#[expect(
    clippy::unnecessary_min_or_max,
    reason = "the identity at both signed limits is the claim under test"
)]
mod operands;

#[test]
fn both_tie_cases_signed_extrema_and_checked_operands_match_rust_branches() {
    for x in i8::MIN..=i8::MAX {
        assert_eq!(operands::extremes(x), x);
        for y in i8::MIN..=i8::MAX {
            assert_eq!(operands::lower(x, y), if x <= y { x } else { y });
            assert_eq!(operands::higher(x, y), if x > y { x } else { y });
        }
    }
    for x in 0..u8::MAX {
        for y in 1..=u8::MAX {
            let a = x + 1;
            let b = y - 1;
            assert_eq!(operands::checked(x, y), if a <= b { a } else { b });
            assert_eq!(operands::raised(x, y), if a > b { a } else { b });
        }
    }
}

#[test]
fn changing_only_the_body_replays_a_wrong_quote_in_rust() {
    use verificable::testing::Tester;
    for (expression, replay, input, result) in [
        ("n.max(10)", "v1-00", "0", "10"),
        ("n.min(11)", "v1-0b", "11", "11"),
    ] {
        let changed = PRICE.replace("n.min(10)", expression);
        assert_ne!(changed, PRICE);
        let tester = Tester {
            replay: Some(replay.into()),
            ..Tester::default()
        };
        for report in [
            tester.sample(&changed, "cap").unwrap(),
            tester.test(&changed, Some("quote")).unwrap(),
        ] {
            assert_eq!(report.exit_code(), 7, "{report:?}");
            let evidence = report.json();
            assert_eq!(evidence["verified"], false);
            let failure = &evidence["targets"][0]["failure"];
            assert_eq!(failure["input"]["n"], input);
            assert_eq!(failure["result"], result);
            assert_eq!(failure["replay"], replay);
        }
        assert!(
            tester.test(PRICE, Some("quote")).unwrap().targets[0]
                .failure
                .is_none()
        );
    }
}

#[test]
fn an_operand_can_panic_even_if_it_cannot_be_the_result() {
    use verificable::testing::Tester;
    for (name, replay, input) in [("right", "v1-ff01", "255"), ("left", "v1-00", "0")] {
        let tester = Tester {
            replay: Some(replay.into()),
            ..Tester::default()
        };
        let report = tester.sample(OVERFLOWS, name).unwrap();
        assert_eq!(report.exit_code(), 7, "{report:?}");
        let value = report.json();
        let failure = &value["targets"][0]["failure"];
        assert_eq!(failure["kind"], "function_panicked");
        assert_eq!(failure["input"]["n"], input);
        assert_eq!(failure["replay"], replay);
    }
}

#[cfg(unix)]
#[path = "minmax/proof.rs"]
mod proof;
