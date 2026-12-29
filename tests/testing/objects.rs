//! Two arguments of one type can be the same object, as for a real caller.
use super::*;

const DIRECT: &str = r"
use std::{cell::Cell, sync::Arc};

#[hax_lib::ensures(|_| future(a).get() == b.get() && future(b).get() == a.get())]
pub fn swap(a: &Cell<u32>, b: &Cell<u32>) {
    a.set(a.get() ^ b.get());
    b.set(a.get() ^ b.get());
    a.set(a.get() ^ b.get());
}

/// The caller promises two objects.
#[hax_lib::requires(!std::ptr::eq(a, b))]
#[hax_lib::ensures(|_| future(a).get() == b.get() && future(b).get() == a.get())]
pub fn swap_two(a: &Cell<u32>, b: &Cell<u32>) {
    a.set(a.get() ^ b.get());
    b.set(a.get() ^ b.get());
    a.set(a.get() ^ b.get());
}

#[hax_lib::ensures(|_| future(a).get() == b.get() && future(b).get() == a.get())]
pub fn swap_any(a: &Cell<u32>, b: &Cell<u32>) { a.swap(b) }

#[hax_lib::ensures(|value| value == *x)]
pub fn take(x: Arc<u32>) -> u32 { Arc::try_unwrap(x).unwrap() }

#[hax_lib::requires(Arc::strong_count(&x) == 1)]
#[hax_lib::ensures(|value| value == *x)]
pub fn take_last(x: Arc<u32>) -> u32 { Arc::try_unwrap(x).unwrap() }

#[hax_lib::ensures(|value| value == *x)]
pub fn take_any(x: Arc<u32>) -> u32 { Arc::try_unwrap(x).unwrap_or_else(|x| *x) }

/// Neither the caller nor the other argument may have it.
pub fn alone(x: Arc<u32>, y: Arc<u32>) -> u32 {
    if Arc::strong_count(&x) == 2 { assert!(!Arc::ptr_eq(&x, &y)); }
    *x
}

pub struct Account { cents: Cell<u32> }

impl Account {
    #[hax_lib::requires(self.cents.get() >= 1 && other.cents.get() < 100)]
    #[hax_lib::ensures(|_| future(other).cents.get() == other.cents.get() + 1)]
    pub fn give(&self, other: &Self) {
        self.cents.set(self.cents.get() - 1);
        other.cents.set(other.cents.get() + 1);
    }
}
";

fn called(value: &Value, name: &str) -> Value {
    target(value, name)["failure"]["input"]["called as"].clone()
}

#[test]
fn a_sample_counts_only_the_objects_passed_to_the_function() {
    let source = r#"
use std::cell::Cell;

#[hax_lib::requires(n == 11 && !left.get() && std::ptr::eq(left, right))]
pub fn shared(n: u64, left: &Cell<bool>, right: &Cell<bool>) {
    println!("shared");
}

#[hax_lib::requires(n == 11 && !left.get() && !std::ptr::eq(left, right))]
pub fn distinct(n: u64, left: &Cell<bool>, right: &Cell<bool>) {
    println!("distinct {}", right.get());
}
"#;
    let dir = verificable::Workspace::create(None).unwrap();
    for (name, expected) in [
        ("shared", vec!["shared"]),
        ("distinct", vec!["distinct false", "distinct true"]),
    ] {
        let keep = dir.dir().join(name);
        let value = json(
            command(&["--cases", "3", "--seed", "0", "--function", name, "--keep"]).arg(&keep),
            source,
        );
        assert_eq!(value["exit_code"], 8, "{value}");
        let t = target(&value, name);
        assert_eq!(t["status"], "incomplete", "{t}");
        let run = &t["methods"][0];
        let count = expected.len() as u64;
        assert_eq!(run["exhaustive"], false);
        assert_eq!(run["inputs"], count);
        assert_eq!(run["attempts"], 60);
        let rejected = run["filtered"].as_u64().unwrap();
        let repeated = run["duplicates"].as_u64().unwrap();
        assert_eq!(count + rejected + repeated, 60);
        let log = fs::read_to_string(keep.join("test.log")).unwrap();
        let mut calls: Vec<_> = log.lines().collect();
        calls.sort_unstable();
        assert_eq!(calls, expected);
    }
}

#[test]
fn exhaustive_calls_preserve_aliases_values_and_live_owners() {
    let source = r"
use std::{cell::Cell, sync::Arc};

pub fn pair(a: &Cell<bool>, b: &Cell<bool>) {}
pub fn three(a: &Cell<bool>, b: &Cell<bool>, c: &Cell<bool>) {}
pub fn mixed(a: &Cell<Option<bool>>, flag: bool, b: &Cell<Option<bool>>) {}
pub fn owners(a: Arc<bool>, b: Arc<bool>) {}
#[hax_lib::requires(std::ptr::eq(a, b) && a.get())]
pub fn one(a: &Cell<bool>, b: &Cell<bool>) {}
";
    let value = json(&mut command(&["--cases", "1"]), source);
    assert_eq!(value["exit_code"], 6, "{value}");
    // With d values, a pair has d shared and d*d distinct inputs. Each
    // selected Arc also has two possibilities for a live caller clone.
    for (name, attempts, inputs, filtered) in [
        ("pair", 16, 2 + 4, 0),
        ("three", 216, 2 + 3 * 4 + 8, 0),
        ("mixed", 72, 2 * (3 + 9), 0),
        ("owners", 64, 4 + 16, 0),
        ("one", 16, 1, 5),
    ] {
        let run = &target(&value, name)["methods"][0];
        assert_eq!(run["exhaustive"], true, "{run}");
        assert_eq!(run["attempts"], attempts);
        assert_eq!(run["inputs"], inputs, "{name}: {run}");
        assert_eq!(run["filtered"], filtered);
        assert_eq!(run["duplicates"], attempts - inputs - filtered);
    }
}

#[test]
fn the_exhaustive_limit_counts_calls_even_when_they_have_many_recordings() {
    let source = r"
use std::cell::Cell;

pub fn within(a: &Cell<bool>, b: &Cell<bool>, mask: [bool; 13]) {}
pub fn larger(a: &Cell<bool>, b: &Cell<bool>, mask: [bool; 14]) {}
";
    let value = json(&mut command(&["--cases", "1"]), source);
    assert_eq!(value["exit_code"], 6, "{value}");
    // 16 recordings for the two cells describe just six possible calls.
    let within = &target(&value, "within")["methods"][0];
    assert_eq!(within["exhaustive"], true, "{within}");
    assert_eq!(within["inputs"], 6 * (1 << 13));
    let larger = &target(&value, "larger")["methods"][0];
    assert_eq!(larger["exhaustive"], false, "{larger}");
    assert_eq!(larger["inputs"], 1);
}

#[test]
fn a_v1_replay_keeps_the_unused_object_and_the_original_selection() {
    let source = r"
use std::cell::Cell;
pub fn toggle(a: &Cell<bool>, b: &Cell<bool>) {
    if std::ptr::eq(a, b) { assert!(a.get()); }
}
";
    // The first object is true and the second false. Both arguments use
    // the second object, so the assertion sees false.
    let token = "v1-01000100";
    let value = json(
        &mut command(&["--function", "toggle", "--replay", token]),
        source,
    );
    assert_eq!(value["exit_code"], 7, "{value}");
    let failure = &target(&value, "toggle")["failure"];
    assert_eq!(failure["reproduced"], true);
    assert_eq!(failure["replay"], token);
    assert_eq!(failure["input"]["a"], "Cell::new(true)");
    assert_eq!(failure["input"]["b"], "Cell::new(false)");
    assert_eq!(called(&value, "toggle"), "toggle(&b, &b)");
}

#[test]
fn arguments_of_one_type_can_be_the_same_object() {
    let value = json(&mut command(&["--cases", "300"]), DIRECT);
    for (name, call) in [
        ("swap", "swap(&b, &b)"),
        ("take", "take(x.clone())"),
        ("alone", "alone(y, y)"),
        ("Account::give", "Account::give(&other, &other)"),
    ] {
        assert_eq!(called(&value, name), call, "{}", target(&value, name));
    }
    for name in ["swap_two", "swap_any", "take_last", "take_any"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
    let token = target(&value, "swap")["failure"]["replay"]
        .as_str()
        .unwrap();
    let again = json(
        &mut command(&["--function", "swap", "--replay", token]),
        DIRECT,
    );
    assert_eq!(called(&again, "swap"), called(&value, "swap"), "{again}");
}

#[test]
fn overlapping_calls_can_get_the_same_objects_in_another_order() {
    let source = r"
use tokio::sync::Mutex;

#[cfg_attr(any(), verificable::cancel_invariant(from.try_lock().is_ok() && to.try_lock().is_ok()))]
pub async fn twice(from: &Mutex<u32>, to: &Mutex<u32>) {
    let mut from = from.lock().await;
    let mut to = to.lock().await;
    std::mem::swap(&mut *from, &mut *to);
}

/// One call can now wait for the other one, which waits for the first.
#[hax_lib::requires(!std::ptr::eq(from, to))]
#[cfg_attr(any(), verificable::cancel_invariant(from.try_lock().is_ok() && to.try_lock().is_ok()))]
pub async fn crossed(from: &Mutex<u32>, to: &Mutex<u32>) {
    let mut from = from.lock().await;
    let mut to = to.lock().await;
    std::mem::swap(&mut *from, &mut *to);
}

#[hax_lib::ensures(|_| true)]
#[cfg_attr(any(), verificable::cancel_invariant(from.try_lock().is_ok() && to.try_lock().is_ok()))]
pub async fn ordered(from: &Mutex<u32>, to: &Mutex<u32>) {
    if std::ptr::eq(from, to) { return; }
    let forward = (from as *const Mutex<u32>) < (to as *const Mutex<u32>);
    let (first, second) = if forward { (from, to) } else { (to, from) };
    let mut first = first.lock().await;
    let mut second = second.lock().await;
    std::mem::swap(&mut *first, &mut *second);
}
";
    let value = json(&mut command(&["--cases", "300"]), source);
    let twice = &target(&value, "twice")["failure"];
    assert_eq!(
        (&twice["kind"], &twice["method"]),
        (&"deadlock".into(), &"pbt".into()),
        "{twice}"
    );
    assert_eq!(called(&value, "twice"), "twice(&to, &to)");
    let crossed = &target(&value, "crossed")["failure"];
    assert_eq!(
        (&crossed["kind"], &crossed["method"]),
        (&"deadlock".into(), &"schedules".into()),
        "{crossed}"
    );
    let input = crossed["input"].as_object().unwrap();
    let calls: Vec<_> = input
        .iter()
        .filter(|(name, _)| name.contains("called as"))
        .collect();
    assert_eq!(calls.len(), 1, "{crossed}");
    assert_eq!(calls[0].1, "crossed(&to, &from)");
    assert_eq!(target(&value, "ordered")["status"], "tested", "{value}");
}
