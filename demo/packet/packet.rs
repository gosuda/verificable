#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|result| result > x && result == x + 1)]
pub fn increment(x: u8) -> u8 {
    x + 1
}

#[hax_lib::ensures(|accepted| accepted == (length >= 1 && length <= 4096))]
pub fn valid_length(length: u32) -> bool {
    length != 0 && length < 4097
}
