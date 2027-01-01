//! End-to-end checks for the extra expression proof on eligible functions.
#![cfg(not(windows))]

use verificable::{Error, Mode, inspect, verify};

const SOURCE: &str = r#"
#[hax_lib::ensures(|r| r == !x)]
pub fn flip(x: u8) -> u8 { !x }

#[hax_lib::ensures(|r| r == (if x > y { x - y } else { 0 }))]
pub fn excess(x: u16, y: u16) -> u16 { if x > y { x - y } else { 0 } }

#[hax_lib::requires(x < 100)]
#[hax_lib::ensures(|r| r == x * 2)]
pub fn twice(x: u32) -> u32 { x * 2 }

#[hax_lib::requires(y != 0)]
#[hax_lib::ensures(|r| r == x / y)]
pub fn quotient(x: u64, y: u64) -> u64 { x / y }

#[hax_lib::ensures(|r| r == (y == 0 || x % y == 0))]
pub fn multiple(x: u8, y: u8) -> bool { y == 0 || x % y == 0 }

#[hax_lib::ensures(|r| r == (!x && x != y))]
pub fn flag(x: bool, y: bool) -> bool { !x && x != y }

#[hax_lib::ensures(|r| r == x)]
pub fn local(x: u8) -> u8 { let y = x; y }
"#;

#[test]
#[ignore = "runs hax and Lean, including the proofs of all three modules"]
fn checked_arithmetic_and_short_circuiting_keep_their_original_guards() {
    let (result, listing) = inspect::collect(|| verify(SOURCE));
    assert_eq!(result.unwrap().theorems.len(), 7);
    let declarations = listing.unwrap().declarations;
    let targets = |role: &str| {
        declarations
            .iter()
            .filter(|d| d.role == role)
            .map(|d| d.target.as_str())
            .collect::<Vec<_>>()
    };
    let supported = ["flip", "excess", "twice", "quotient", "multiple", "flag"];
    for part in ["body", "post", "pre"] {
        let expected: &[_] = if part == "pre" {
            &["twice", "quotient"]
        } else {
            &supported
        };
        for suffix in ["", "_compile", "_iff"] {
            let role = format!("semantic_{part}{suffix}");
            assert_eq!(targets(&role), expected, "{role}");
        }
    }
    assert_eq!(targets("semantic_correct"), supported);
    assert!(targets("source_correct").contains(&"local"));
    assert!(
        declarations
            .iter()
            .all(|d| !d.role.starts_with("semantic_") || d.goals.is_none())
    );
}

const INC: &str = "#[hax_lib::requires(x < 255 && a <= b)]
#[hax_lib::ensures(|r| r > x && r == x + 1)]
fn inc(x:u8,a:bool,b:bool)->u8{x+1}";
const BIT: &str = "fn bit(x:bool)->bool{(if x{1u8}else{0u8})==1u8}";

#[test]
#[ignore = "runs two fresh hax extractions and Lean kernel replays"]
fn boolean_order_and_typed_literals_receive_independent_proofs() {
    for (source, mode, name, part, operators) in [
        (INC, Mode::Contracts, "inc", "pre", ["Bin.ble", "Expr.and"]),
        (
            BIT,
            Mode::PanicFreedom,
            "bit",
            "body",
            ["Expr.ite", "literal"],
        ),
    ] {
        let (result, listing) = inspect::collect(|| verify(source));
        let report = result.unwrap();
        assert_eq!(report.mode, mode);
        assert_eq!(report.theorems.len(), 1);
        assert_eq!(
            report.theorems[0].name,
            format!("subject.{name}.spec.proof")
        );
        let declarations = listing.unwrap().declarations;
        let claim = |role: &str| {
            declarations
                .iter()
                .find(|d| d.target == name && d.role == role)
                .unwrap_or_else(|| panic!("missing {role} for {name}"))
        };
        claim("source_correct");
        claim("semantic_correct");
        claim(&format!("semantic_{part}_compile"));
        claim(&format!("semantic_{part}_iff"));
        let tree = claim(&format!("semantic_{part}"));
        for operator in operators {
            assert!(
                tree.dependencies
                    .contains(&format!("Verificable.Semantics.{operator}"))
            );
        }
        if mode == Mode::PanicFreedom {
            assert!(!declarations.iter().any(|d| d.role == "semantic_pre"));
        }
    }
}

#[test]
#[ignore = "runs hax and Lean on two false postconditions"]
fn false_postconditions_leave_open_goals_and_no_inspection() {
    // inc(0, false, false) meets the guard but fails a < b. bit(true) returns true.
    for wrong in [
        INC.replace("r > x", "a < b && r > x"),
        format!("#[hax_lib::ensures(|r| r != x)] {BIT}"),
    ] {
        let (result, listing) = inspect::collect(|| verify(&wrong));
        assert!(matches!(result, Err(Error::OpenGoals { .. })), "{result:?}");
        assert!(listing.is_none());
    }
}
