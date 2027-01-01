pub fn count_on(n: u8) -> u8 {
    let mut i = 0u8;
    let mut remaining = n;
    while i < n {
        i += 1;
        remaining -= 1;
    }
    remaining
}
