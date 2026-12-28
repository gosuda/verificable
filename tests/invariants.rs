// Exercise the very Rust sources extracted by the proof tests.
mod account {
    include!("../cases/account.rs");
}
mod calls {
    include!("../cases/calls.rs");
}
mod grid {
    include!("../demo/grid/grid.rs");
}
mod names {
    include!("../cases/names.rs");
}
mod plain {
    include!("../cases/plain.rs");
}
mod reading {
    include!("../cases/reading.rs");
}
mod references {
    include!("../cases/references.rs");
}
mod quota {
    include!("../demo/quota/quota.rs");
}

#[test]
fn saturating_and_conditional_increments_have_different_domains() {
    for x in u8::MIN..=u8::MAX {
        assert_eq!(plain::bump(x), x.saturating_add(1));
    }
    for x in u8::MIN..u8::MAX {
        for increment in [
            names::by,
            names::end,
            names::fun,
            names::theorem,
            names::import,
        ] {
            assert_eq!(increment(x), x + 1);
        }
    }
}

#[test]
fn a_grid_extension_counts_the_corner_once() {
    for rows in 0u16..255 {
        for columns in 0u16..255 {
            // Count the new row (including its corner), then the old rows' extra cells.
            let border = (0..=columns).count() + (0..rows).count();
            assert_eq!(usize::from(grid::added_cells(rows, columns)), border);
        }
    }
}

#[test]
fn the_caller_prefers_the_second_nonzero_argument_even_when_it_is_smaller() {
    for (x, y, first, second) in [
        (0, 0, 0, 0),
        (0, u32::MAX, u32::MAX, u32::MAX),
        (u32::MAX, 0, u32::MAX, u32::MAX),
        (1, u32::MAX, 1, u32::MAX),
        (u32::MAX, 1, u32::MAX, 1),
        (7, 7, 7, 7),
    ] {
        assert_eq!(calls::choose(x, y), first);
        assert_eq!(calls::forward(x, y), second);
        assert_eq!(names::maximum(x, y), x.max(y));
    }
}

#[test]
fn replacement_returns_the_previous_word_and_updates_only_the_borrowed_slot() {
    let mut words = [11, 0, 17];
    for (old, next) in [(0, u16::MAX), (u16::MAX, u16::MAX), (u16::MAX, 0)] {
        assert_eq!(references::replace(&mut words[1], next), old);
        assert_eq!(references::read(&words[1]), next);
        assert_eq!(words, [11, next, 17]);
    }
}

#[test]
fn balance_changes_preserve_identity_through_the_last_allowed_increment() {
    for id in [0, u32::MAX] {
        let mut account = account::Account { balance: 0, id };
        assert_eq!(account.set(u32::MAX), 0);
        assert_eq!((account.balance(), account.id), (u32::MAX, id));
        assert_eq!(account.set(99), u32::MAX);
        assert_eq!((account.balance(), account.id), (99, id));
        account.increment();
        assert_eq!((account.balance(), account.id), (100, id));
    }
}

#[test]
fn reading_returns_the_full_unsigned_value() {
    for value in [0, 1, u32::MAX] {
        assert_eq!(reading::Reading { value }.get(), value);
    }
}

#[test]
fn a_single_unit_then_full_capacity_can_each_be_refunded_only_once() {
    let mut q = quota::Quota {
        remaining: 5,
        reserved: 0,
        generation: 0,
    };
    let state = |q: &quota::Quota| (q.remaining, q.reserved, q.generation);
    assert!(q.try_reserve(1));
    assert_eq!(state(&q), (4, 1, 1));
    assert!(q.cancel(1));
    assert_eq!(state(&q), (5, 0, 1));
    assert!(q.try_reserve(5));
    assert_eq!(state(&q), (0, 5, 2));
    for ticket in [1, 1, 3] {
        assert!(!q.cancel(ticket));
        assert_eq!(state(&q), (0, 5, 2));
    }
    assert!(q.cancel(2));
    assert_eq!(state(&q), (5, 0, 2));
    assert!(!q.cancel(2));
    assert_eq!(state(&q), (5, 0, 2));
}
