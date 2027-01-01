// Keep these two statements on separate lines for the coverage regression.
#[hax_lib::requires(x < 127)]
#[hax_lib::ensures(|result| result > 0)]
pub fn adjust(x: i8) -> i16 {
    if x == 127 {
        let maximum = i16::from(x);
        maximum + 1
    } else {
        i16::from(x) + 129
    }
}
