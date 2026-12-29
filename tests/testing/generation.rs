//! Exercise the generated program. Each condition is also the Rust oracle:
//! a body that runs on a bad input must fail, even if the planner accepted it.
use super::{Method, Pin, command, json, registered, run, target};
use serde_json::json as object;
use std::{collections::BTreeSet, fs};
use verificable::{Workspace, testing::Generation};

const SPLIT: &str = r"#[hax_lib::requires((1..=9999).contains(&a) && (1..=9999).contains(&b) && a + b == 10000)]
#[hax_lib::ensures(|sum| sum == 10000)]
pub fn split(a: u64, b: u64) -> u64 {";

#[test]
fn ordinary_flags_are_independent_of_guided_integer_offsets() {
    let source = r"
#[hax_lib::requires(n > 0 && flag == (n % 2 == 1))]
pub fn odd(n: u64, flag: bool) { assert_eq!(flag, n & 1 != 0); }
#[hax_lib::requires(n > 0 && flag == (n % 2 == 1))]
pub fn odd_first(flag: bool, n: u64) { assert_eq!(flag, n & 1 != 0); }
#[hax_lib::requires(n > 0 && flag == (n % 2 == 0))]
pub fn even(n: u64, flag: bool) { assert_eq!(flag, n & 1 == 0); }
#[hax_lib::requires(n > 0 && flag == (n % 2 == 0))]
pub fn even_first(flag: bool, n: u64) { assert_eq!(flag, n & 1 == 0); }
";
    for seed in ["0", "1", "7", "42", "1234"] {
        let value = json(&mut command(&["--cases", "32", "--seed", seed]), source);
        assert_eq!(value["exit_code"], 6, "{value}");
        for name in ["odd", "odd_first", "even", "even_first"] {
            let t = target(&value, name);
            assert_eq!(t["generation"], "partial", "{t}");
            let run = &t["methods"][0];
            assert_eq!(run["inputs"], 32, "seed {seed}, {name}: {run}");
            assert_eq!(run["exhaustive"], false);
            let attempts = run["attempts"].as_u64().unwrap();
            assert!(attempts <= 32 * 20);
            assert_eq!(
                attempts,
                32 + run["filtered"].as_u64().unwrap() + run["duplicates"].as_u64().unwrap()
            );
        }
    }
}

#[test]
fn many_different_splits_from_the_same_registered_contract() {
    let source = format!("{SPLIT} for _ in 0..1 {{}} a + b }}");
    let value = json(&mut command(&["--cases", "1024", "--seed", "0"]), &source);
    let split = target(&value, "split");
    assert_eq!(value["exit_code"], 6, "{value}");
    assert_eq!(split["generation"], "direct");
    let run = &split["methods"][0];
    assert_eq!(run["inputs"], 1024);
    assert_eq!(run["exhaustive"], false);
    assert_eq!(run["duplicates"], 0);
    assert!(run["guided"].as_u64().unwrap() >= 1024);
    assert!((1024..=1050).contains(&run["attempts"].as_u64().unwrap()));
    // Includes independent boundary controls outside the narrow domain.
    assert!(run["filtered"].as_u64().unwrap() > 0);

    let pin = Pin {
        name: "split",
        methods: &[Method::Pbt],
        header: SPLIT,
        uses: &[],
    };
    let report = registered(&source, &[pin]).unwrap();
    assert_eq!(report.exit_code(), 6, "{report:?}");
    let split = &report.targets[0];
    assert_eq!(split.generation, Some(Generation::Direct));
    assert_eq!(split.methods[0].inputs, 50);
    assert!(split.methods[0].guided >= 50);
}

#[test]
fn ranges_dependencies_and_reversed_parameters_run_as_rust() {
    let source = r"
#[hax_lib::requires(10_000 < a && a <= 20_000 && a == b && c > b)]
pub fn ordered(c: u64, b: u64, a: u64) {
    for _ in 0..1 { assert!(10_000 < a && a <= 20_000 && a == b && b < c); }
}
#[hax_lib::requires(i128::MIN + 500 <= x && x < i128::MIN + 1500)]
pub fn negative(x: i128) { assert!((500..1500).contains(&(x - i128::MIN))); }
#[hax_lib::requires(u128::MAX - 1200 < x && x <= u128::MAX - 200)]
pub fn positive(x: u128) { assert!((200..1200).contains(&(u128::MAX - x))); }
#[hax_lib::requires(a > 0 && b > 0 && a <= u64::MAX - b && a + b == balance)]
pub fn guarded(a: u64, balance: u64, b: u64) {
    for _ in 0..1 { assert!(a > 0 && b > 0 && a + b == balance); }
}
#[hax_lib::requires((1..).contains(&a) && b > 0 && a <= u64::MAX / 2 && b <= u64::MAX / 2 && a + b == balance)]
pub fn half(a: u64, b: u64, balance: u64) {
    for _ in 0..1 { assert!(a > 0 && b > 0 && a + b == balance); }
}
#[hax_lib::requires(a > 0 && b > 0 && a.checked_add(b).is_some() && a + b == balance)]
pub fn checked(balance: u64, b: u64, a: u64) {
    for _ in 0..1 { assert!(a > 0 && b > 0 && a + b == balance); }
}
#[hax_lib::requires(a > 0 && b > 0 && u128::from(balance) == u128::from(a) + u128::from(b))]
pub fn widened(balance: u64, a: u64, b: u64) {
    for _ in 0..1 { assert!(a > 0 && b > 0 && a + b == balance); }
}
#[hax_lib::requires(returned <= paid && refund <= paid - returned)]
pub fn remaining(refund: u64, returned: u64, paid: u64) {
    for _ in 0..1 { assert!(returned + refund <= paid); }
}
type Amount = u64;
#[hax_lib::requires(*returned <= *paid && *refund <= *paid - *returned)]
pub fn borrowed(paid: &Amount, returned: &Amount, refund: &mut Amount) {
    *refund += *returned;
    assert!(*refund <= *paid);
}
#[hax_lib::requires(!items.is_empty() && i < items.len())]
pub fn slice(i: usize, items: &[u8]) -> u8 { items[i] }
#[hax_lib::requires(items.len() > i && !items.is_empty())]
pub fn vector(items: Vec<u8>, i: usize) -> u8 { items[i] }
#[hax_lib::requires(!items.is_empty() && i == items.len() - 1)]
pub async fn last(i: usize, items: &[u8]) -> u8 { items[i] }
";
    let value = json(&mut command(&["--cases", "80", "--seed", "7"]), source);
    assert_eq!(value["exit_code"], 6, "{value}");
    for name in [
        "ordered",
        "negative",
        "positive",
        "guarded",
        "half",
        "checked",
        "widened",
        "remaining",
        "borrowed",
        "slice",
        "vector",
        "last",
    ] {
        let t = target(&value, name);
        assert_eq!(t["generation"], "direct", "{t}");
        let pbt = &t["methods"][0];
        assert_eq!(pbt["inputs"], 80, "{pbt}");
        assert_eq!(pbt["exhaustive"], false);
        assert!(pbt["attempts"].as_u64().unwrap() < 110, "{pbt}");
        assert!(pbt["guided"].as_u64().unwrap() >= 70, "{pbt}");
    }
}

#[test]
fn related_arguments_shrink_together_and_replay_as_ordinary_choices() {
    let source = r"
#[hax_lib::requires(a > 0 && b > 0 && a <= 9999 && b <= 9999 && a + b == 10000)]
#[hax_lib::ensures(|r| r == a)]
pub fn broken(a: u64, b: u64) -> u64 {
    for _ in 0..1 {}
    if a >= 2718 { a + 1 } else { a }
}
#[hax_lib::requires(a > 0 && b > 0 && a <= 9999 && b <= 9999 && a + b == 10000)]
#[hax_lib::ensures(|r| r == a)]
pub fn reversed(b: u64, a: u64) -> u64 {
    for _ in 0..1 {}
    if a >= 2718 { a + 1 } else { a }
}
#[hax_lib::requires(a > 0 && a == b)]
#[hax_lib::ensures(|r| r == a)]
pub fn same(a: u64, b: u64) -> u64 {
    for _ in 0..1 {}
    if a >= 2027 { a - 1 } else { a }
}
#[hax_lib::requires(!items.is_empty() && items.len() > i)]
#[hax_lib::ensures(|r| r == items[i])]
pub fn at(i: usize, items: &[u8]) -> u8 {
    if i >= 4 { items[i] ^ 1 } else { items[i] }
}
";
    let value = json(&mut command(&["--cases", "32"]), source);
    assert_eq!(value["exit_code"], 7, "{value}");
    for (name, input) in [
        ("broken", object!({"a": "2718", "b": "7282"})),
        ("reversed", object!({"a": "2718", "b": "7282"})),
        ("same", object!({"a": "2027", "b": "2027"})),
        ("at", object!({"i": "4", "items": "[0, 0, 0, 0, 0]"})),
    ] {
        let failure = &target(&value, name)["failure"];
        assert_eq!(failure["kind"], "ensures_violated", "{failure}");
        assert_eq!(failure["input"], input);
        assert_eq!(failure["shrunk"], true);
        assert_eq!(failure["reproduced"], true);
    }
    // Pre-existing v1 inputs contain the two raw arguments, even when the
    // current generator would reject or construct them differently.
    let replay = |token: &str| {
        json(
            &mut command(&["--function", "broken", "--replay", token]),
            source,
        )
    };
    let failure = &target(&value, "broken")["failure"];
    assert_eq!(failure["replay"], "v1-9e15f238");
    let again = replay("v1-9e15f238");
    assert_eq!(
        target(&again, "broken")["failure"]["input"],
        failure["input"]
    );
    let rejected = replay("v1-0101");
    assert_eq!(rejected["exit_code"], 8);
    assert_eq!(target(&rejected, "broken")["methods"][0]["filtered"], 1);
}

#[test]
fn no_bound_past_an_effect_or_overflow_can_hide_a_panic() {
    let source = r"
#[hax_lib::requires(a > 0 && b > 0 && a + b == balance)]
pub fn add(a: u64, b: u64, balance: u64) { for _ in 0..1 {} }
#[hax_lib::requires(refund <= paid - returned && returned <= paid)]
pub fn sub(returned: u64, refund: u64, paid: u64) { for _ in 0..1 {} }
#[hax_lib::requires(returned <= paid && refund <= paid - returned)]
pub fn signed(paid: i64, returned: i64, refund: i64) { for _ in 0..1 {} }
#[hax_lib::requires(items[0] == 0 && !items.is_empty())]
pub fn empty(items: &[u8]) { for _ in 0..1 {} }
#[hax_lib::requires(a == 12345 && b + 1 > 0 && b < u64::MAX)]
pub fn late(a: u64, b: u64) { for _ in 0..1 {} }
#[hax_lib::requires(a == 500 && b - a <= i64::MAX)]
pub fn signed_suffix(a: i64, b: i64) { for _ in 0..1 {} }
#[hax_lib::requires(n == 123 && paid - returned <= u64::MAX)]
pub fn difference_suffix(n: u64, paid: u64, returned: u64) { for _ in 0..1 {} }
#[hax_lib::requires(check(a) && a < u64::MAX)]
pub fn effect(a: u64) { for _ in 0..1 {} }
fn check(a: u64) -> bool { assert!(a != u64::MAX); true }
struct u128;
impl u128 {
    fn from(a: u64) -> u64 { assert!(a != u64::MAX); a }
}
#[hax_lib::requires(u128::from(a) == 9 && a < 1000)]
pub fn shadow(a: u64) { for _ in 0..1 {} }
";
    let value = json(&mut command(&["--cases", "1"]), source);
    assert_eq!(value["exit_code"], 7, "{value}");
    for (name, mode) in [
        ("add", "partial"),
        ("sub", "filter"),
        ("signed", "partial"),
        ("empty", "filter"),
        ("late", "partial"),
        ("signed_suffix", "partial"),
        ("difference_suffix", "partial"),
        ("effect", "filter"),
        ("shadow", "filter"),
    ] {
        let t = target(&value, name);
        assert_eq!(t["generation"], mode, "{t}");
        assert_eq!(t["failure"]["kind"], "requires_panicked", "{t}");
        assert!(t["notes"].as_array().is_some_and(|notes| !notes.is_empty()));
    }
    let add = target(&value, "add");
    assert_eq!(add["methods"][0]["inputs"], 0, "{add}");
    assert_eq!(target(&value, "sub")["failure"]["input"]["paid"], "0");
    assert_eq!(target(&value, "empty")["failure"]["input"]["items"], "[]");
    assert_eq!(
        target(&value, "effect")["failure"]["input"]["a"],
        u64::MAX.to_string()
    );
}

#[test]
fn mixed_boundaries_use_argument_positions_even_after_a_narrow_guard() {
    let source = r"
#[hax_lib::requires(tag == 37 && paid > 0 && paid - spent <= 1)]
pub fn free_first(spent: u64, tag: u64, paid: u64) { for _ in 0..1 {} }
#[hax_lib::requires(tag == 37 && paid > 0 && paid - spent <= 1)]
pub fn free_last(paid: u64, tag: u64, spent: u64) { for _ in 0..1 {} }
#[hax_lib::requires(tag == 37 && paid > 0 && spent > 0 && paid - spent <= 1)]
pub fn both(paid: u64, tag: u64, spent: u64) { for _ in 0..1 {} }
#[hax_lib::requires(tag == 37 && paid > 0 && fee > 0 && spent > 0 && paid - spent <= fee)]
pub fn three(paid: u64, tag: u64, spent: u64, fee: u64) { for _ in 0..1 {} }
#[hax_lib::requires(tag == 37 && paid > 0 && fee > 0 && spent > 0 && paid - spent <= fee)]
pub fn reversed(spent: u128, tag: u64, paid: u128, fee: u128) { for _ in 0..1 {} }
#[hax_lib::requires(tag == 37 && paid > 0 && paid >= spent && paid - spent <= 1)]
pub fn guarded(spent: u64, tag: u64, paid: u64) { for _ in 0..1 {} }
#[hax_lib::requires(a == 37 && i.count_ones() < 10)]
pub fn wide(a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, g: u64, h: u64, i: u64) {
    for _ in 0..1 {}
}
";
    let value = json(&mut command(&["--cases", "1", "--seed", "0"]), source);
    for name in ["free_first", "free_last", "both", "three", "reversed"] {
        let t = target(&value, name);
        assert_eq!(t["generation"], "partial", "{t}");
        assert_eq!(t["failure"]["kind"], "requires_panicked", "{t}");
        assert_eq!(t["failure"]["input"]["tag"], "37");
    }
    assert_eq!(target(&value, "guarded")["status"], "tested");
    let wide = target(&value, "wide");
    assert_eq!(wide["status"], "incomplete", "{wide}");
    let run = &wide["methods"][0];
    assert_eq!(run["attempts"], 20);
    assert!(run["inputs"].as_u64().unwrap() > 0);
    assert!(run["reason"].as_str().unwrap().contains("boundary probes"));
}

#[test]
fn literal_hints_survive_guidance_and_apply_to_either_part_of_a_sum() {
    let source = r"
#[hax_lib::requires(x > 0 && x < u64::MAX)]
pub fn rare(x: u64) { for _ in 0..1 { assert!(x != 271828); } }
#[hax_lib::requires(1_000_000 <= x && x <= 2_000_000)]
pub fn middle(x: u64) { for _ in 0..1 { assert!(x != 1_500_000); } }
#[hax_lib::requires(a > 0 && b > 0 && a < 10_000 && b < 10_000 && a + b == 10_000)]
pub fn right(a: u64, b: u64) { for _ in 0..1 { assert!(b != 3141); } }
#[hax_lib::requires(a > 0 && b > 0 && a <= u64::MAX - b && a + b == balance)]
pub fn upper(a: u64, b: u64, balance: u64) {
    for _ in 0..1 { assert!(b < u64::MAX - 1); }
}
";
    let value = json(&mut command(&["--cases", "32", "--seed", "0"]), source);
    for (name, input) in [
        ("rare", object!({"x": "271828"})),
        ("middle", object!({"x": "1500000"})),
        ("right", object!({"a": "6859", "b": "3141"})),
        (
            "upper",
            object!({
                "a": "1", "b": (u64::MAX - 1).to_string(), "balance": u64::MAX.to_string()
            }),
        ),
    ] {
        let failure = &target(&value, name)["failure"];
        assert_eq!(failure["kind"], "function_panicked", "{value}");
        assert_eq!(failure["input"], input);
        assert_eq!(failure["reproduced"], true);
    }
}

#[test]
fn alternate_encodings_of_one_input_do_not_satisfy_a_budget() {
    // The generator can pick +0.0 as a small integer or by its bits.
    // A positive sign test excludes the distinguishable -0.0.
    let source = r"
#[hax_lib::requires(x == 1234567 && y == 0.0 && y.is_sign_positive())]
pub fn only_zero(x: u64, y: f64) { for _ in 0..1 {} }
#[hax_lib::requires(xs.len() == 1 && xs[0] == 0.0 && xs[0].is_sign_positive())]
pub fn one_vec(xs: Vec<f32>) { for _ in 0..1 {} }
";
    let value = json(&mut command(&["--cases", "2", "--seed", "1"]), source);
    assert_eq!(value["exit_code"], 8, "{value}");
    for name in ["only_zero", "one_vec"] {
        let run = &target(&value, name)["methods"][0];
        assert_eq!(run["status"], "missing", "{run}");
        assert_eq!(run["inputs"], 1, "{run}");
        assert_eq!(run["attempts"], 40);
        assert!(run["duplicates"].as_u64().unwrap() > 0);
    }
}

#[test]
fn each_candidate_reaches_an_opaque_predicate_once_in_source_order() {
    let source = r#"
fn keep(x: u64) -> bool { println!("predicate {x}"); x % 2 == 0 }
#[hax_lib::requires(10_000 <= x && x < 20_000 && keep(x))]
pub fn effect(x: u64) { for _ in 0..1 {} println!("called {x}"); }
"#;
    let dir = Workspace::create(None).unwrap();
    let execute = |name: &str| {
        let keep = dir.dir().join(name);
        let mut cmd = command(&[
            "--function",
            "effect",
            "--cases",
            "32",
            "--seed",
            "22",
            "--keep",
            keep.to_str().unwrap(),
        ]);
        let output = run(&mut cmd, source);
        let text = String::from_utf8(output.stdout).unwrap();
        assert_eq!(output.status.code(), Some(6), "{text}");
        assert!(
            text.contains("generation=partial") && text.contains("guided="),
            "{text}"
        );
        fs::read_to_string(keep.join("test.log")).unwrap()
    };
    let log = execute("first");
    assert_eq!(log, execute("again"));
    let mut evaluated = BTreeSet::new();
    let mut called = 0;
    let mut lines = log.lines();
    while let Some(line) = lines.next() {
        let x: u64 = line.strip_prefix("predicate ").unwrap().parse().unwrap();
        assert!((10_000..20_000).contains(&x) && evaluated.insert(x));
        if x.is_multiple_of(2) {
            assert_eq!(lines.next().unwrap(), format!("called {x}"));
            called += 1;
        }
    }
    assert_eq!(called, 32);
    assert!(evaluated.len() > called);
}
