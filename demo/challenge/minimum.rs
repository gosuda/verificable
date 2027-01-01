#[hax_lib::ensures(|r| r == (if requested < paid { requested } else { paid }))]
pub fn refund_min(paid: u64, requested: u64) -> u64 {
    if requested < paid { requested } else { paid }
}
