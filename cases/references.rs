#[hax_lib::ensures(|r| r == *x)]
pub fn read(x: &u16) -> u16 {
    *x
}

#[hax_lib::ensures(|old| old == *x && *future(x) == next)]
pub fn replace(x: &mut u16, next: u16) -> u16 {
    let old = *x;
    *x = next;
    old
}
