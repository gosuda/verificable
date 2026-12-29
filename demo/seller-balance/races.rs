use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Barrier, Mutex};
use std::thread;
use subject::{cas, locked, next_balance};

fn one_call(start: u64, amount: u64, refund: bool) -> [(bool, u64); 2] {
    let mutex = Mutex::new(start);
    let atomic = AtomicU64::new(start);
    [
        (locked(&mutex, amount, refund), mutex.into_inner().unwrap()),
        (cas(&atomic, amount, refund), atomic.into_inner()),
    ]
}

#[test]
fn full_refund() {
    let results = one_call(10_000, 10_000, true);
    println!(
        "Full refund of 10000. Expected (true, 0), got Mutex {:?}, CAS {:?}",
        results[0], results[1]
    );
    assert_eq!(results, [(true, 0); 2]);
}

#[test]
fn exact_amount_or_no_change() {
    let max = u64::MAX;
    for (start, amount, refund, expected) in [
        (10_000, 7_000, true, (true, 3_000)),
        (3_000, 7_000, true, (false, 3_000)),
        (3_000, 0, true, (false, 3_000)),
        (3_000, 0, false, (false, 3_000)),
        (0, 1, true, (false, 0)),
        (0, max, false, (true, max)),
        (max - 1, 1, false, (true, max)),
        (max - 1, 2, false, (false, max - 1)),
        (max, 1, false, (false, max)),
        (max, max, true, (true, 0)),
    ] {
        assert_eq!(
            one_call(start, amount, refund),
            [expected; 2],
            "{start} {amount} {refund}"
        );
    }
}

// Count accepted requests. Either buyer may win.
fn race(buyers: usize, requests: usize, update: impl Fn() -> bool + Sync) -> usize {
    let start = Barrier::new(buyers);
    thread::scope(|scope| {
        let handles: Vec<_> = (0..buyers)
            .map(|_| {
                scope.spawn(|| {
                    start.wait();
                    (0..requests).filter(|_| update()).count()
                })
            })
            .collect();
        handles.into_iter().map(|h| h.join().unwrap()).sum()
    })
}

#[test]
fn only_one_refund_fits() {
    let mutex = Mutex::new(10_000);
    let atomic = AtomicU64::new(10_000);
    let m = race(2, 1, || locked(&mutex, 7_000, true));
    let a = race(2, 1, || cas(&atomic, 7_000, true));
    for (name, count, balance) in [
        ("Mutex", m, mutex.into_inner().unwrap()),
        ("CAS", a, atomic.into_inner()),
    ] {
        println!("{name} accepted {count}/2 refunds of 7000, balance {balance}");
        assert_eq!((count, balance), (1, 3_000));
    }
}

#[test]
fn deposits_are_never_lost() {
    let mutex = Mutex::new(0);
    let atomic = AtomicU64::new(0);
    let m = race(8, 4_096, || locked(&mutex, 5, false));
    let a = race(8, 4_096, || cas(&atomic, 5, false));
    assert_eq!((m, mutex.into_inner().unwrap()), (32_768, 163_840));
    assert_eq!((a, atomic.into_inner()), (32_768, 163_840));
}

#[test]
fn split_load_store_accepts_both_refunds() {
    let seller = AtomicU64::new(10_000);
    let both_read = Barrier::new(2);
    let count = race(2, 1, || {
        let old = seller.load(SeqCst);
        let next = next_balance(old, 7_000, true);
        both_read.wait(); // Both buyers saw 10000 before either could write.
        seller.store(next, SeqCst);
        next != old
    });
    let balance = seller.into_inner();
    println!("Broken load/store accepted {count}/2 refunds of 7000, balance {balance}");
    assert_eq!((count, balance), (2, 3_000));
}
