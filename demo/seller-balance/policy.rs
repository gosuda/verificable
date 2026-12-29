// A rejected request leaves the balance unchanged. Zero is always rejected.
#[hax_lib::ensures(|next| if amount == 0 {
    next == balance
} else if refund {
    if amount > balance {
        next == balance
    } else {
        next < balance && balance - next == amount
    }
} else if amount > 0xffff_ffff_ffff_ffff - balance {
    next == balance
} else {
    next > balance && next - balance == amount
})]
pub fn next_balance(balance: u64, amount: u64, refund: bool) -> u64 {
    if refund {
        if balance >= amount {
            balance - amount
        } else {
            balance
        }
    } else if balance <= 0xffff_ffff_ffff_ffff - amount {
        balance + amount
    } else {
        balance
    }
}
