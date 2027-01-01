#[hax_lib::ensures(|r| if x <= y { r == x } else { r == y })]
pub fn lower(x: i8, y: i8) -> i8 {
    x.min(y)
}

#[hax_lib::ensures(|r| if x > y { r == x } else { r == y })]
pub fn higher(x: i8, y: i8) -> i8 {
    x.max(y)
}

#[hax_lib::ensures(|r| r == x)]
pub fn extremes(x: i8) -> i8 {
    x.min(127).max(-128)
}

#[hax_lib::requires(x < 255 && y > 0)]
#[hax_lib::ensures(|r| if x + 1 <= y - 1 { r == x + 1 } else { r == y - 1 })]
pub fn checked(x: u8, y: u8) -> u8 {
    (x + 1).min(y - 1)
}

#[hax_lib::requires(x < 255 && y > 0)]
#[hax_lib::ensures(|r| if x + 1 > y - 1 { r == x + 1 } else { r == y - 1 })]
pub fn raised(x: u8, y: u8) -> u8 {
    (x + 1).max(y - 1)
}
