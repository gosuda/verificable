#[hax_lib::ensures(|r| (a == 0 && r == b) || (a != 0 && r == a))]
pub fn choose(a: u32, b: u32) -> u32 {
    if a == 0 { b } else { a }
}

#[hax_lib::ensures(|r| (y == 0 && r == x) || (y != 0 && r == y))]
pub fn forward(x: u32, y: u32) -> u32 {
    choose(y, x)
}
