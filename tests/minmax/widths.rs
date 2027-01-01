#[hax_lib::ensures(|r| if x <= y { r == x } else { r == y })]
pub fn lower16(x: u16, y: u16) -> u16 {
    let smaller = x.min(y);
    smaller.max(0)
}

#[hax_lib::ensures(|r| if x > y { r == x } else { r == y })]
pub fn higher32(x: u32, y: u32) -> u32 {
    let first = x * 1;
    first.max(y / 1)
}

#[hax_lib::ensures(|r| r <= 9)]
pub fn digit64(x: u64, y: u64) -> u64 {
    (x % 10).min(y)
}

#[hax_lib::ensures(|r| r <= 127)]
pub fn signed(x: i8, y: i8) -> i8 {
    (x / 2).max(y % 3)
}
