#[hax_lib::requires(x > 0)]
pub fn next(x: u8) -> u8 {
    x
}

pub fn load(x: u32, y: u32) -> u32 {
    x.wrapping_add(y)
}

// Two distinct panic sites and a false postcondition.
#[hax_lib::ensures(|r| r == x)]
pub fn classify(x: u8) -> u8 {
    if x < 4 {
        panic!("first")
    }
    if x < 7 {
        panic!("second")
    }
    x.wrapping_add(1)
}
