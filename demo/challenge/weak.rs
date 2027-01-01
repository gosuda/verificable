#[hax_lib::ensures(|r| r <= paid)]
pub fn refund_zero(paid: u64, requested: u64) -> u64 {
    0
}

#[hax_lib::ensures(|r| r <= paid)]
pub fn refund_full(paid: u64, requested: u64) -> u64 {
    paid
}
