// Compile the same functions that the verifier reads from the packet example.
#[path = "../cases/packet.rs"]
mod packet;

#[test]
fn increment_advances_every_allowed_byte_by_one() {
    for x in 0..u8::MAX {
        let result = packet::increment(x);
        assert!(result > x, "increment({x}) returned {result}");
        assert_eq!(u16::from(result), u16::from(x) + 1, "increment({x})");
    }
}

#[test]
fn valid_length_accepts_the_entire_inclusive_range() {
    for length in 1..=4096 {
        assert!(packet::valid_length(length), "rejected {length}");
    }
}

#[test]
fn valid_length_rejects_zero_and_oversized_packets() {
    for length in [0, 4097, 4098, u32::MAX] {
        assert!(!packet::valid_length(length), "accepted {length}");
    }
}
