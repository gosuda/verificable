use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

// Single-call oracle for both wrappers. No other buyer acts during this check.
pub fn conforms(old: u64, new: u64, amount: u64, refund: bool, accepted: bool) -> bool {
    let expected = if refund {
        old.checked_sub(amount)
    } else {
        old.checked_add(amount)
    };
    accepted == (amount != 0 && expected.is_some()) && new == expected.unwrap_or(old)
}

#[hax_lib::ensures(|accepted| conforms(
    *seller.lock().unwrap(), *future(seller).lock().unwrap(), amount, refund, accepted
))]
pub fn locked(seller: &Mutex<u64>, amount: u64, refund: bool) -> bool {
    let mut balance = seller.lock().unwrap();
    let next = next_balance(*balance, amount, refund);
    let accepted = next != *balance;
    *balance = next;
    accepted
}

#[hax_lib::ensures(|accepted| conforms(
    seller.load(Relaxed), future(seller).load(Relaxed), amount, refund, accepted
))]
pub fn cas(seller: &AtomicU64, amount: u64, refund: bool) -> bool {
    let mut old = seller.load(Relaxed);
    loop {
        let next = next_balance(old, amount, refund);
        if next == old {
            return false;
        }
        match seller.compare_exchange(old, next, Relaxed, Relaxed) {
            Ok(_) => return true,
            Err(observed) => old = observed,
        }
    }
}
