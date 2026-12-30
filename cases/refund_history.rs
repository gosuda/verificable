// One sequential call, for every u32 balance and request. Check this file
// with `cargo verificable --edition 2024 cases/refund_history.rs` (or 2021).
#[hax_lib::ensures(|approved|
    if amount == 0 || amount > *balance {
        !approved && *future(balance) == *balance
    } else {
        approved && *future(balance) == *balance - amount
    }
)]
pub fn refund(balance: &mut u32, amount: u32) -> bool {
    let before = *balance;
    if amount > 0 && amount <= before {
        *balance = before - amount;
        true
    } else {
        false
    }
}
