//! End-to-end checks for the extra expression proof on eligible functions.
#![cfg(not(windows))]

use verificable::{inspect, verify};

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
