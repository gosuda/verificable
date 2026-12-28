#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|r| r > x)]
pub fn by(x: u8) -> u8 {
    x + 1
}

#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|r| r > x)]
pub fn end(x: u8) -> u8 {
    x + 1
}

#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|r| r > x)]
pub fn fun(x: u8) -> u8 {
    x + 1
}

#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|r| r > x)]
pub fn theorem(x: u8) -> u8 {
    x + 1
}

#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|r| r > x)]
pub fn import(x: u8) -> u8 {
    x + 1
}

#[hax_lib::ensures(|r| r >= subject && r >= other && (r == subject || r == other))]
pub fn maximum(subject: u32, other: u32) -> u32 {
    if subject < other { other } else { subject }
}
