use std::sync::atomic::{AtomicU64, Ordering::SeqCst};

fn refund(seller: &AtomicU64, amount: u64) -> bool {
    let balance = seller.load(SeqCst);
    if balance < amount {
        return false;
    }
    seller.store(balance - amount, SeqCst);
    true
}

fn main() {
    let seller = AtomicU64::new(10_000);
    std::thread::scope(|s| {
        let a = s.spawn(|| refund(&seller, 7_000));
        let b = s.spawn(|| refund(&seller, 7_000));
        (a.join().unwrap(), b.join().unwrap())
    });
}
