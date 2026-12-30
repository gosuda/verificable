pub fn fee(xs: &[u8]) -> u8 {
    xs.first().copied().unwrap_or_default()
}
