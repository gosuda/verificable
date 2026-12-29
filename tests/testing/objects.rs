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
