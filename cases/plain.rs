pub fn bump(x: u8) -> u8 {
    if x < 255 { x + 1 } else { x }
}

#[cfg(test)]
mod tests {
    #[test]
    fn ordinary_input() {
        assert_eq!(super::bump(7), 8);
    }
}
