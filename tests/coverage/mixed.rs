// Two native modules map back to one physical line.
pub fn safe(x: i8) -> i8 { x } pub unsafe fn raw(x: i8) -> i8 { x }

#[hax_lib::requires(x != 7)]
pub fn branch(x: i8) -> i8 {
    if x == 7 {
        99
    } else {
        x
    }
}

pub async fn later(x: i8) -> i8 {
    x
}

pub fn half(x: u8) -> u8 { x / 2 }
