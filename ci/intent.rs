use subject::Quota;

fn empty_slot() -> Quota {
    Quota {
        remaining: 5,
        reserved: 0,
        generation: 0,
    }
}

fn outcome(accepted: bool, q: &Quota) -> (bool, u32, u32, u32) {
    (accepted, q.remaining, q.reserved, q.generation)
}

#[test]
fn one_unit_is_enough() {
    let mut q = empty_slot();
    assert_eq!(outcome(q.try_reserve(1), &q), (true, 4, 1, 1));
}

#[test]
fn rejected_requests_preserve_the_slot() {
    let mut q = empty_slot();
    assert_eq!(outcome(q.try_reserve(0), &q), (false, 5, 0, 0));
    assert_eq!(outcome(q.try_reserve(6), &q), (false, 5, 0, 0));
    assert_eq!(outcome(q.try_reserve(3), &q), (true, 2, 3, 1));
    assert_eq!(outcome(q.try_reserve(2), &q), (false, 2, 3, 1));
}

#[test]
fn replaying_an_old_cancel_keeps_the_new_reservation() {
    let mut q = empty_slot();
    assert_eq!(outcome(q.try_reserve(3), &q), (true, 2, 3, 1));
    assert_eq!(outcome(q.cancel(1), &q), (true, 5, 0, 1));
    assert_eq!(outcome(q.try_reserve(3), &q), (true, 2, 3, 2));
    assert_eq!(outcome(q.cancel(1), &q), (false, 2, 3, 2));
    assert_eq!(outcome(q.cancel(2), &q), (true, 5, 0, 2));
}
