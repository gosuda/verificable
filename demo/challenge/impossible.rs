#[hax_lib::requires(x <= 127 && x * 2 == 7)]
#[hax_lib::ensures(|r| r == x)]
pub fn impossible(x: u8) -> u8 {
    x
}
