// The body of increment with a deliberately false postcondition.
#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|result| result == x)]
pub fn off_by_one(x: u8) -> u8 {
    x + 1
}
