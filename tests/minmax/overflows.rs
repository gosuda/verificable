#[hax_lib::ensures(|r| r == 0)]
pub fn right(n: u8) -> u8 {
    0u8.min(n + 1)
}

#[hax_lib::ensures(|r| r == 255)]
pub fn left(n: u8) -> u8 {
    (n - 1).max(255)
}
