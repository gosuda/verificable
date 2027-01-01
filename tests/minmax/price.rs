#[hax_lib::ensures(|r| r <= 10 && (if n > 10 { r == 10 } else { r == n }))]
pub fn cap(n: u8) -> u8 {
    n.min(10)
}

#[hax_lib::ensures(|r| r <= 10 && (if n > 10 { r == 10 } else { r == n }))]
pub fn price(n: u8) -> u8 {
    cap(n)
}

#[hax_lib::ensures(|r| r <= 10 && (if n > 10 { r == 10 } else { r == n }))]
pub fn quote(n: u8) -> u8 {
    price(n)
}
