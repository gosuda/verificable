use subject::valid_length;

#[test]
fn reject_empty_0() {
    assert!(!valid_length(0));
}

#[test]
fn accept_minimum_1() {
    assert!(valid_length(1));
}

#[test]
fn accept_payload_1500() {
    assert!(valid_length(1500));
}

#[test]
fn accept_4095() {
    assert!(valid_length(4095));
}

#[test]
fn reject_4097() {
    assert!(!valid_length(4097));
}
