use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;

fn withdraw(balance: &AtomicU64, amount: u64) -> bool {
    loop {
        let seen = balance.load(Ordering::SeqCst);
        if seen < amount {
            return false;
        }
        if balance
            .compare_exchange(seen, seen - amount, Ordering::SeqCst, Ordering::SeqCst)
            .is_ok()
        {
            return true;
        }
    }
}

fn main() {
    let available = AtomicU64::new(10_000);
    thread::scope(|group| {
        group.spawn(|| withdraw(&available, 7_000));
        group.spawn(|| withdraw(&available, 7_000));
    });
}
