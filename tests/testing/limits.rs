//! What a result does not say must be part of the result.
use super::*;

fn notes(value: &Value, name: &str) -> String {
    let notes = target(value, name)["notes"].as_array().unwrap();
    let notes: Vec<_> = notes.iter().map(|n| n.as_str().unwrap()).collect();
    notes.join("\n")
}

#[test]
fn a_contract_that_checks_nothing_is_not_reported_as_one() {
    let source = r"
#[hax_lib::ensures(|_| true)]
pub fn always(v: &[u32]) -> usize { v.len() }
#[hax_lib::ensures(|result| { let limit = 1; limit + 1 == 2 })]
pub fn constant(v: &[u32]) -> usize { v.len() }
#[hax_lib::ensures(|result| result == v.len())]
pub fn length(v: &[u32]) -> usize { v.len() }
#[hax_lib::ensures(|_| future(v).len() == v.len())]
pub fn same(v: &mut [u32]) { v.sort() }
#[hax_lib::requires(v.len() < 3)]
pub fn limited(v: &[u32]) -> usize { v.len() }
#[cfg_attr(any(), verificable::cancel_invariant(n.load(SeqCst) < 9 || true))]
pub async fn invariant(n: &AtomicU32) { n.load(SeqCst); tokio::task::yield_now().await; }
use std::sync::atomic::{AtomicU32, Ordering::SeqCst};
";
    let value = planned(source);
    for (name, property, empty) in [
        ("always", "panic_freedom", true),
        ("constant", "panic_freedom", true),
        ("length", "contracts", false),
        ("same", "contracts", false),
        ("limited", "panic_freedom", false),
        ("invariant", "contracts", false),
    ] {
        assert_eq!(target(&value, name)["property"], property, "{value}");
        let noted = notes(&value, name).contains("ensures uses neither the result nor");
        assert_eq!(noted, empty, "{name}: {value}");
    }
}

#[test]
fn events_that_a_test_never_causes_are_noted() {
    let source = r"
use std::{cell::Cell, sync::{Arc, Condvar, Mutex, atomic::{AtomicU32, Ordering::SeqCst}}};
pub struct Counter { n: AtomicU32 }
pub fn shared(c: &Counter) { let n = c.n.load(SeqCst); c.n.store(n.wrapping_add(1), SeqCst); }
pub fn owner(m: Arc<Mutex<u8>>) { let _ = m.lock().unwrap(); }
pub fn exclusive(c: &mut Counter) { *c.n.get_mut() = 1; for _ in 0..1 {} }
pub fn cell(c: &Cell<u8>) { c.set(1); for _ in 0..1 {} }
pub async fn weak(n: &AtomicU32) { let _ = n.compare_exchange_weak(0, 1, SeqCst, SeqCst); }
pub async fn strong(n: &AtomicU32) { let _ = n.compare_exchange(0, 1, SeqCst, SeqCst); }
pub async fn waiter(c: &Condvar, m: &Mutex<bool>) { let open = m.lock().unwrap(); if !*open { let _ = c.wait(open); } }
";
    let value = planned(source);
    let threads = "races between threads were not tested";
    let weak = "compare_exchange_weak only failed when the value differed";
    let wait = "Condvar::wait only returned after a notification";
    for (name, expected) in [
        ("shared", Some(threads)),
        ("owner", Some(threads)),
        ("exclusive", None),
        ("cell", None),
        ("weak", Some(weak)),
        ("strong", None),
        ("waiter", Some(wait)),
    ] {
        let notes = notes(&value, name);
        for text in [threads, weak, wait] {
            let wanted = expected == Some(text);
            assert_eq!(notes.contains(text), wanted, "{name}: {text}: {value}");
        }
    }
}

/// This test never needs the memory: a request above the limit fails at once.
#[test]
fn a_function_cannot_take_all_memory() {
    let source = r"
pub fn large(more: bool) -> usize {
    let mut all: Vec<Vec<u8>> = Vec::new();
    for _ in 0..1 { all.push(Vec::with_capacity(if more { 5 << 30 } else { 1 })); }
    all.len()
}
pub fn asks(a: bool) -> usize {
    let mut all: Vec<u8> = Vec::new();
    for _ in 0..1 { assert!(all.try_reserve(5 << 30).is_err()); }
    all.len()
}
pub fn fits(n: u32) -> usize {
    let mut all: Vec<u8> = Vec::new();
    for _ in 0..1 { all.reserve_exact(n as usize); }
    all.len()
}
";
    let value = json(&mut command(&["--cases", "100"]), source);
    let large = &target(&value, "large")["failure"];
    assert_eq!(
        (&large["kind"], &large["input"]["more"]),
        (&"crashed".into(), &"true".into()),
        "{large}"
    );
    let message = large["message"].as_str().unwrap();
    assert!(
        message.contains("memory allocation of 5368709120 bytes failed"),
        "{message}"
    );
    for name in ["asks", "fits"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
}
