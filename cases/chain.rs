#[hax_lib::ensures(|r| r <= n)]
pub fn cap(n: u8) -> u8 {
    if n > 10 { 10 } else { n }
}

#[hax_lib::ensures(|r| r <= n)]
pub fn price(n: u8) -> u8 {
    cap(n)
}

#[hax_lib::ensures(|r| r <= 10)]
pub fn quote(n: u8) -> u8 {
    price(n)
}
