//! Run `cargo verificable --fresh tests/balance/count_on.rs` for panic
//! freedom or add `#[hax_lib::ensures(|r| r == 0)]` to prove the result.
//! The Rust boundary cases and proof inputs share the same function. The
//! stalled variant only goes through parsing, extraction and proof search.
#[path = "balance/count_on.rs"]
mod example;

use std::{fs, time::Duration};
use verificable::{Error, Mode, Scope, Verifier, Workspace, plan, scan, verification_mode};

const ORIGINAL: &str = include_str!("balance/count_on.rs");
const POST: &str = "#[hax_lib::ensures(|r| r == 0)]";

#[test]
fn returns_zero_for_empty_and_full_balances() {
    for n in [0, 1, 2, u8::MAX - 1, u8::MAX] {
        assert_eq!(example::count_on(n), 0, "n={n}");
    }
}

#[test]
fn keeps_the_body_and_any_existing_contracts_in_the_extraction() {
    let annotated = format!("{POST}\n{ORIGINAL}");
    let bounded = format!("#[hax_lib::requires(n <= 100)]\n{annotated}");
    for (source, mode) in [
        (ORIGINAL, Mode::PanicFreedom),
        (&annotated, Mode::Contracts),
        (&bounded, Mode::Contracts),
    ] {
        let inventory = scan(source, None).unwrap();
        assert!(inventory.blockers.is_empty(), "{inventory:?}");
        assert_eq!(inventory.scope, Scope::File);
        assert_eq!(inventory.targets.len(), 1);
        assert_eq!(inventory.targets[0].requires, source == bounded);
        assert_eq!(verification_mode(source).unwrap(), mode);
        assert_eq!(
            plan(source, Some("count_on")).unwrap(),
            [("count_on".into(), mode)]
        );
        let scratch = Workspace::create(None).unwrap();
        let keep = scratch.dir().join("proof");
        let verifier = Verifier {
            timeout: Duration::ZERO,
            keep: Some(keep.clone()),
            ..Verifier::default()
        };
        assert!(matches!(
            verifier.verify_selected(source, None),
            Err(Error::Timeout("hax"))
        ));
        let extracted = fs::read_to_string(keep.join("src/lib.rs")).unwrap();
        if mode == Mode::PanicFreedom {
            assert_eq!(
                extracted,
                format!("#[hax_lib::ensures(|verificable_result| true)]\n{source}")
            );
        } else {
            assert_eq!(extracted, source);
        }
    }
}

#[test]
fn recognizes_both_update_orders_and_both_results() {
    for width in ["u8", "u16", "u32", "u64"] {
        for steps in ["cursor += 1; left -= 1;", "left -= 1; cursor += 1;"] {
            for result in ["cursor", "left"] {
                let source = format!(
                    "fn transfer(size: {width}) -> {width} {{
                        let mut cursor: {width} = 0;
                        let mut left: {width} = size;
                        while cursor < size {{ {steps} }}
                        {result}
                    }}"
                );
                assert_eq!(verification_mode(&source).unwrap(), Mode::PanicFreedom);
            }
        }
    }
}

fn controls() -> String {
    let with_post = format!("{POST}\n{ORIGINAL}").replace("\r\n", "\n");
    let change = |old: &str, new: &str| {
        assert!(with_post.contains(old));
        with_post.replace(old, new)
    };
    [
        ("wrong_result", change("    remaining\n", "    i\n")),
        ("short", change("i < n", "i + 1 < n")),
        ("underflow", change("remaining -= 1", "remaining -= 2")),
        ("overflow", change("i += 1", "i += 2")),
        ("stalled", change("= 1;", "= 0;")),
        ("wrong_post", change("r == 0", "r == 1")),
        // This safe, terminating loop returns n. Its first step for n > 0
        // violates the proposed invariant even though the contract holds.
        (
            "bad_invariant",
            change("remaining -= 1", "remaining -= 0").replace("r == 0", "r <= n"),
        ),
    ]
    .map(|(name, source)| source.replace("count_on", name))
    .concat()
}

#[test]
fn recognizes_bad_steps_and_results_as_proof_obligations() {
    let source = controls();
    let targets = plan(&source, None).unwrap();
    assert_eq!(targets.len(), 7);
    assert!(targets.iter().all(|(_, mode)| *mode == Mode::Contracts));
}

#[test]
fn rejects_ambiguous_bindings_and_unsupported_control_flow() {
    for (from, to) in [
        ("n: u8", "n: &u8"),
        ("n: u8", "n: u8, other: u8"),
        ("mut i", "i"),
        ("mut i", "mut i: u16"),
        ("0u8", "1u8"),
        ("mut remaining", "mut remaining: u32"),
        ("mut remaining", "mut n"),
        ("mut remaining", "mut i"),
        ("remaining = n", "remaining = i"),
        ("remaining = n", "remaining = 0"),
        ("while", "'outer: while"),
        ("while i < n", "for _ in 0..n"),
        ("i < n", "i <= n"),
        ("i < n", "i + 2 < n"),
        ("i < n", "i + n < n"),
        ("i < n", "remaining + 1 < n"),
        ("i < n", "i < remaining"),
        ("i < n", "remaining < n"),
        ("i += 1;", "while i < n { i += 1; }"),
        ("i += 1;", "i += 1; break;"),
        ("i += 1;", "i += 1; continue;"),
        ("i += 1;", "#[cfg(unix)] i += 1;"),
        ("remaining -= 1", "#[cfg(unix)] remaining -= 1"),
        ("remaining -= 1", "remaining -= i"),
        ("remaining -= 1", "remaining -= 1u16"),
        ("remaining -= 1", "remaining -= 256"),
        ("remaining -= 1", "remaining += 1"),
        ("remaining -= 1", "i -= 1"),
        ("remaining -= 1", "remaining -= 1; i += 1"),
        ("    remaining\n", "    n\n"),
        ("    remaining\n", "    remaining + 1\n"),
    ] {
        let source = format!(
            "{POST}\n{}",
            ORIGINAL.replace("\r\n", "\n").replace(from, to)
        );
        assert!(verification_mode(&source).is_err(), "{source}");
        assert!(plan(&source, None).is_err(), "{source}");
    }
}

#[test]
fn keeps_contract_and_selection_checks_for_balances() {
    let annotated = format!("{POST}\n{ORIGINAL}");
    for source in [
        format!("#[hax_lib::requires(n > 0)]\n{ORIGINAL}"),
        format!("#[hax_lib::requires(n > 255)]\n{annotated}"),
        format!("const remaining: u8 = 0;\n{annotated}"),
        format!("type u8 = u16;\n{annotated}"),
        format!("{annotated}\n{POST} fn call(x: u8) -> u8 {{ count_on(x) }}"),
        format!("{annotated}\nfn other(n: u8) -> u8 {{ n }}"),
    ] {
        assert!(plan(&source, None).is_err(), "{source}");
    }
    let collision = format!("{ORIGINAL}\nfn count_on_loop(n: u8) -> u8 {{ n }}");
    assert!(
        matches!(verificable::verify(&collision), Err(Error::Input(why)) if why.contains("count_on_loop"))
    );
}

#[cfg(not(windows))]
#[path = "balance/lean.rs"]
mod lean;
