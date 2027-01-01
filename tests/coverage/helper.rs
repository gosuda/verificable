pub fn helper(xs: &[u8]) -> usize {
    if xs.len() == 301 {
        let special = 99;
        special
    } else {
        xs.len()
    }
}

pub fn caller(x: i8) -> usize {
    helper(&[x as u8; 301])
}
