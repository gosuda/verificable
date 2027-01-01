#![forbid(unsafe_code)]

#[expect(
    clippy::implicit_saturating_sub,
    reason = "the proof input exercises a branch and checked subtraction"
)]
mod held_out;
#[path = "false.rs"]
mod negative;

#[test]
fn counterexample() {
    let x = 0;
    let result = negative::off_by_one(x);
    assert_eq!(result, 1);
    assert_ne!(result, x);
}

#[test]
fn square_differences() {
    for side in 0..128 {
        for step in 0..128 {
            let area = held_out::square_growth(side, step);
            assert_eq!(area, step * (side + side + step));
        }
    }
}

#[test]
fn capacity_boundaries() {
    assert_eq!(held_out::headroom(0, u16::MAX), u16::MAX);
    assert_eq!(held_out::headroom(u16::MAX, u16::MAX), 0);
    for rows in [0, 1, 255] {
        for cols in [0, 1, 255] {
            for capacity in [0, 1, 65024, 65025, u16::MAX] {
                let room = held_out::spare_capacity(rows, cols, capacity);
                assert_eq!(room, capacity.saturating_sub(rows * cols));
            }
        }
    }
}
