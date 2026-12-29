use super::{Generation, Kind, MAX_LENGTH, Plan, analyze};
use crate::testing::harness::choices::Rng;

const U: Kind = Kind::Unsigned(64);

fn read(expr: &str, params: &[(&str, Kind)]) -> Plan {
    analyze(&syn::parse_str(expr).unwrap(), params)
}

fn check(expr: &str, params: &[(&str, Kind)], valid: impl Fn(&[u128]) -> bool) {
    let plan = read(expr, params);
    assert_eq!(plan.generation(), Generation::Direct, "{expr}");
    let mut rng = Rng::new(0);
    for attempt in 0..256 {
        let values = plan.draw(|max| match attempt {
            0 => 0,
            1 => max,
            _ => rng.up_to(max),
        });
        let values: Vec<_> = values.into_iter().map(Option::unwrap).collect();
        assert!(valid(&values), "{expr} on {values:?}");
    }
}

#[test]
fn extreme_values_use_the_whole_primitive_range() {
    for (kind, lo, hi) in [
        (Kind::Signed(8), i8::MIN as u128, i8::MAX as u128),
        (Kind::Signed(128), i128::MIN as u128, i128::MAX as u128),
        (Kind::Unsigned(128), 0, u128::MAX),
    ] {
        let plan = read("x == y", &[("x", kind), ("y", kind)]);
        for (edge, expected) in [(false, lo), (true, hi)] {
            assert_eq!(plan.draw(|n| if edge { n } else { 0 }), [Some(expected); 2]);
        }
    }
    check(
        "(-100..=50).contains(&x) && x != -7",
        &[("x", Kind::Signed(64))],
        |v| {
            let x = v[0] as i64;
            (-100..=50).contains(&x) && x != -7
        },
    );
    check(
        "u128::MAX - 20 < x && x < u128::MAX",
        &[("x", Kind::Unsigned(128))],
        |v| u128::MAX - 20 < v[0] && v[0] < u128::MAX,
    );
}

#[test]
fn relations_survive_every_choice() {
    let params = [("a", U), ("b", U), ("total", U)];
    check("a < b && b < total", &params, |v| {
        v[0] < v[1] && v[1] < v[2]
    });
    check("a <= b && b == total && a != total", &params, |v| {
        v[0] < v[1] && v[1] == v[2]
    });
    for expr in [
        "a > 0 && b > 0 && a <= u64::MAX - b && a + b == total",
        "a > 0 && b > 0 && (a as u128) + (b as u128) == total as u128",
        "a > 0 && b > 0 && u128::from(total) == u128::from(a) + u128::from(b)",
        "a > 0 && b > 0 && a < 10000 && b < 10000 && total == a + b",
    ] {
        check(expr, &params, |v| {
            let (a, b) = (v[0] as u64, v[1] as u64);
            a > 0 && b > 0 && a + b == v[2] as u64
        });
    }
    check(
        "0 < a && a < 10_000 && b == 10_000 - a",
        &params[..2],
        |v| v[0] > 0 && v[1] > 0 && v[0] + v[1] == 10_000,
    );
    check("b <= total && a <= total - b", &params, |v| {
        v[1] <= v[2] && v[0] <= v[2] - v[1]
    });
}

#[test]
fn collections_and_indices_in_either_order() {
    let index = Kind::Unsigned(usize::BITS);
    for expr in [
        "!xs.is_empty() && i < xs.len()",
        "xs.len() > i && xs.len() != 0",
    ] {
        check(expr, &[("xs", Kind::Length), ("i", index)], |v| {
            v[0] <= MAX_LENGTH as u128 && v[0] > v[1]
        });
        check(expr, &[("i", index), ("xs", Kind::Length)], |v| {
            v[1] <= MAX_LENGTH as u128 && v[0] < v[1]
        });
    }
}

#[test]
fn no_constraint_can_move_ahead_of_a_possible_panic_or_effect() {
    let params = [("a", U), ("b", U)];
    for expr in [
        "a + 1 > 0 && a < 100",
        "b - a == 1 && b >= a",
        "test(a) && a == 10",
        "a as u8 == 7",
        "a < b || a == 10",
    ] {
        let plan = read(expr, &params);
        assert_eq!(plan.generation(), Generation::Filter, "{expr}");
        assert_eq!(plan.draw(|_| unreachable!()), [None, None]);
    }
    for expr in ["a > 0 && test(b) && b == a", "a > 0 && a + b == 3"] {
        let plan = read(expr, &params);
        assert_eq!(plan.generation(), Generation::Partial, "{expr}");
        assert_eq!(plan.draw(|max| max), [Some(u64::MAX.into()), None]);
    }
}

#[test]
fn contradictions_defer_to_the_actual_precondition() {
    for expr in [
        "a < 0",
        "a > u64::MAX",
        "a < b && b <= a",
        "a == 5 && a != 5",
    ] {
        let plan = read(expr, &[("a", U), ("b", U)]);
        assert_eq!(plan.draw(|_| 0), [None, None], "{expr}");
    }
}
