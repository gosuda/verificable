#[hax_lib::requires(x > 0 && x <= 100)]
#[hax_lib::ensures(|r| r == x && (!(x == 0) || r == 1))]
pub fn credit(x: u8) -> u8 {
    x
}
