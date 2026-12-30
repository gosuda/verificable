#[hax_lib::ensures(|r| r <= 20)]
pub fn twice(n: u8) -> u8 {
    let a = small(cap(n));
    a + small(cap(n))
}

#[hax_lib::requires(n < 11)]
#[hax_lib::ensures(|r| r == n)]
pub fn small(n: u8) -> u8 {
    n
}

#[hax_lib::ensures(|r| r <= 10)]
pub fn cap(n: u8) -> u8 {
    if n > 10 { 10 } else { n }
}

#[hax_lib::ensures(|r| r <= 10)]
pub fn bounded(n: u8) -> u8 {
    if n <= 10 { small(n) } else { 10 }
}

#[hax_lib::ensures(|r| r)]
pub fn accepts(n: u8) -> bool {
    n > 10 || small(n) == n
}

#[hax_lib::requires(n <= 10)]
#[hax_lib::ensures(|r| r == n)]
pub fn relay(n: u8) -> u8 {
    small(n)
}

#[hax_lib::requires(n < 10)]
#[hax_lib::ensures(|r| r > n)]
pub fn next(n: u8) -> u8 {
    small(n + 1)
}

#[hax_lib::ensures(|r| r <= 20)]
pub fn combined(n: u8) -> u8 {
    relay(cap(n)) + small(cap(n))
}
