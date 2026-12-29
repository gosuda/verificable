use super::*;
use std::collections::BTreeSet;

#[test]
fn one_free_offset_covers_both_ends_and_avoids_repeated_splits() {
    let config = Config {
        cases: 1024,
        attempts: 1024,
        ..Config::default()
    };
    let positive_split = |&(x, y): &(u64, u64)| {
        (1..=9999).contains(&x) && (1..=9999).contains(&y) && x + y == 10_000
    };
    let filter = Cases::generate(|g| (1 + g.number(9998), 1 + g.number(9998)))
        .requires(positive_split)
        .with(config)
        .prepare();
    assert_eq!(filter.generation, Some(Generation::Filter));
    assert!(filter.exhausted && filter.rejected > 0);
    assert_eq!(filter.probes, 0);

    let sum = |seed| {
        requires!(|x: u64, y: u64| (1..=9999).contains(&x)
            && (1..=9999).contains(&y)
            && x + y == 10_000)
        .with(config)
        .seed(seed)
        .prepare()
    };
    let first = sum(0);
    assert!(first.plans().eq(sum(0).plans()));
    assert!(first.inputs().skip(4).ne(sum(1).inputs().skip(4)));
    let difference = requires!(|x: u64, y: u64| x > 0 && x < 10_000 && y == 10_000 - x)
        .with(config)
        .prepare();
    for batch in [first, difference] {
        assert_eq!(batch.generation, Some(Generation::Direct));
        assert_eq!((batch.attempts, batch.probes), (1024, 6));
        assert_eq!((batch.rejected, batch.duplicates), (0, 0));
        assert!(!batch.exhausted && batch.error.is_none());
        assert!(batch.inputs().all(positive_split));
        let values = batch.inputs().copied().collect::<BTreeSet<_>>();
        assert_eq!(values.len(), 1024);
        assert!(values.contains(&(1, 9999)) && values.contains(&(9999, 1)));
    }
}

#[test]
fn bounds_order_equality_and_mixed_edges_include_wide_and_signed_types() {
    let raw = Cases::any::<(i128, u128)>().prepare();
    assert!(raw.inputs().take(4).copied().eq([
        (0, 0),
        (i128::MAX, u128::MAX),
        (1, 1),
        (i128::MIN, u128::MAX - 1),
    ]));
    let equal = requires!(|x: i128, y: i128| x == y).prepare();
    assert!(equal.inputs().all(|(x, y)| x == y));
    assert!(equal.inputs().any(|&(x, _)| x == i128::MIN));
    assert!(equal.inputs().any(|&(x, _)| x == i128::MAX));
    let wide = requires!(|x: u128, y: u128| x == y).prepare();
    assert!(wide.inputs().any(|&(x, y)| x == u128::MAX && x == y));
    let ranked = requires!(|a: i16, b: i16, c: i16| a < b && b < c).prepare();
    assert_eq!(ranked.generation, Some(Generation::Direct));
    assert_eq!((ranked.inputs().len(), ranked.rejected), (32, 0));
    assert!(ranked.inputs().all(|&(a, b, c)| a < b && b < c));
    let two = requires!(|a: u64, b: u64| a < 10 && b < 10).prepare();
    assert!(
        two.inputs()
            .take(6)
            .copied()
            .eq([(0, 0), (9, 9), (1, 1), (8, 8), (0, 9), (9, 0)])
    );
    let small = requires!(|x: i8| (-3..=3).contains(&x) && x != -1)
        .with(Config {
            cases: 6,
            attempts: 6,
            ..Config::default()
        })
        .prepare();
    assert_eq!(
        small.inputs().copied().collect::<BTreeSet<_>>(),
        BTreeSet::from([-3, -2, 0, 1, 2, 3])
    );
}

#[test]
fn slice_and_vector_indices_use_real_contents_in_either_argument_order() {
    let slices = requires!(|xs: &[u16], i: usize| !xs.is_empty() && i < xs.len()).prepare();
    let vectors = requires!(|i: usize, xs: Vec<u16>| !xs.is_empty() && i < xs.len()).prepare();
    for mode in [slices.generation, vectors.generation] {
        assert_eq!(mode, Some(Generation::Direct));
    }
    assert_eq!((slices.inputs().len(), vectors.inputs().len()), (32, 32));
    assert!(slices.inputs().any(|(xs, i)| xs.len() == 1 && *i == 0));
    assert!(vectors.inputs().any(|(i, xs)| *i == 299 && xs.len() == 300));
    assert!(slices.inputs().all(|(xs, i)| xs.get(*i).is_some()));
    assert!(vectors.inputs().all(|(i, xs)| xs.get(*i).is_some()));
    let partial =
        requires!(|xs: &[u8], i: usize| !xs.is_empty() && i < xs.len() && xs[i] > 0).prepare();
    assert_eq!(partial.generation, Some(Generation::Partial));
    assert!(partial.rejected > 0 && !partial.exhausted);
    assert!(partial.inputs().all(|(xs, i)| xs[*i] > 0));
    let owned = requires!(|xs: &[u8]| !xs.is_empty()).prepare();
    let first: &Vec<u8> = owned.inputs().next().unwrap();
    assert_eq!(first, &[0]);
}

#[test]
fn shortening_a_slice_draws_its_index_again_before_testing_and_replaying() {
    let cases = || requires!(|i: usize, xs: &[u8]| !xs.is_empty() && i < xs.len());
    let start = |(i, xs): &(usize, Vec<u8>)| {
        assert!(xs.get(*i).is_some());
        let length = xs.len() as u64;
        if length == 1 {
            Bits::new(&length)
        } else {
            Bits::bad(&length)
        }
    };
    let report = cases().check("index", start, Bits::snapshot);
    assert_eq!(report.status, Status::Failed);
    let original = report.first_failure.unwrap();
    assert_eq!(original.input().0, 299);
    let reduced = report.shrunk.unwrap();
    assert_eq!(reduced.input().1.len(), 2);
    assert_eq!(cases().accepts(reduced.input()), Ok(true));
    reduced.replay("index", start, Bits::snapshot).unwrap();
}

#[test]
fn nested_vector_boundaries_share_one_element_budget() {
    let generated = Cases::any::<Vec<Vec<Vec<u8>>>>()
        .with(Config {
            cases: 2,
            attempts: 2,
            ..Config::default()
        })
        .prepare();
    let maximal = generated.inputs().last().unwrap();
    assert_eq!(maximal.len(), 300);
    let total = maximal.len()
        + maximal
            .iter()
            .map(|rows| rows.len() + rows.iter().map(Vec::len).sum::<usize>())
            .sum::<usize>();
    assert_eq!(total, 2400);
}

#[test]
fn unsupported_predicates_keep_rust_semantics_and_runtime_filters_cannot_remove_a_relation() {
    let limit = 3;
    let filter = requires!(|n: u64| n.count_ones() > limit).prepare();
    assert_eq!(filter.generation, Some(Generation::Filter));
    assert!(filter.rejected > 0 && !filter.exhausted);
    assert!(filter.inputs().all(|n| n.count_ones() > limit));

    let partial = requires!(|n: u64| (7..1000).contains(&n) && n.count_ones() > limit)
        .requires(|_| false)
        .requires(|n| n.is_multiple_of(2))
        .prepare();
    assert_eq!(partial.generation, Some(Generation::Partial));
    assert!(partial.rejected > 0 && !partial.exhausted);
    assert!(
        partial
            .inputs()
            .all(|n| (7..1000).contains(n) && n.count_ones() > limit && n.is_multiple_of(2))
    );
    let mixed = requires!(|n: u64| n > 9)
        .requires(|n| *n < u64::MAX)
        .prepare();
    let report = mixed.check("bits", Bits::new, Bits::snapshot);
    assert_eq!(report.generation, Some(Generation::Partial));
    assert_eq!(
        (report.status, report.inputs, report.probes),
        (Status::Sampled, 32, 8)
    );
    assert!(mixed.inputs().all(|&x| x > 9 && x < u64::MAX));
}

#[test]
fn impossible_conditions_and_zero_budgets_cannot_pass() {
    let impossible = |cases, attempts| {
        requires!(|x: u64, y: u64| x < y && y <= x)
            .with(Config {
                cases,
                attempts,
                ..Config::default()
            })
            .prepare()
            .run::<()>(|_| unreachable!())
    };
    let empty = impossible(0, 10);
    assert_eq!((empty.status, empty.probes), (Status::Empty, 0));
    let limited = impossible(1, 0);
    assert_eq!((limited.status, limited.probes), (Status::Exhausted, 0));
    let never = impossible(1, 3);
    assert_eq!((never.status, never.paths), (Status::Exhausted, 0));
    assert_eq!((never.attempts, never.rejected, never.probes), (3, 3, 6));
}

#[test]
fn independent_probes_and_real_admissions_surface_panics_and_discard_prefixes() {
    let unsafe_sum =
        requires!(|a: u64, b: u64| a > 0 && b > 0 && a.checked_add(b).expect("bad sum") == 10_000)
            .prepare();
    assert_eq!(unsafe_sum.generation, Some(Generation::Partial));
    assert_eq!((unsafe_sum.probes, unsafe_sum.attempts), (2, 0));
    assert!(unsafe_sum.error.as_ref().unwrap().contains("bad sum"));
    let report = unsafe_sum.run::<()>(|_| unreachable!());
    assert_eq!(report.status, Status::Error);
    assert_eq!((report.inputs, report.paths), (0, 0));

    let upper = requires!(|n: u64| (20..=60).contains(&n) && {
        assert_ne!(n, 60);
        true
    })
    .with(Config {
        cases: 1,
        attempts: 1,
        ..Config::default()
    })
    .prepare();
    assert_eq!((upper.probes, upper.attempts), (6, 0));
    assert!(upper.error.is_some());
    let control = requires!(|n: u64| (20..=60).contains(&n)).prepare();
    let interior = *control.inputs().nth(4).unwrap();
    let late = requires!(|n: u64| (20..=60).contains(&n) && {
        assert_ne!(n, interior);
        true
    })
    .prepare();
    assert_eq!((late.probes, late.attempts), (8, 5));
    assert_eq!((late.inputs().len(), late.plans().len()), (0, 0));
    assert_eq!(
        late.check("bits", Bits::new, Bits::snapshot).status,
        Status::Error
    );
    let runtime = Cases::fixed([1, 2])
        .requires(|&n| {
            assert_ne!(n, 2);
            true
        })
        .check("bits", Bits::new, Bits::snapshot);
    assert_eq!((runtime.status, runtime.paths), (Status::Error, 0));
}

#[test]
fn signed_extremes_expose_unsafe_differences_in_any_argument_order() {
    let config = Config {
        cases: 1,
        attempts: 1,
        ..Config::default()
    };
    let adjacent =
        requires!(|a: i64, b: i64, c: i64| a <= b && c <= b.checked_sub(a).expect("difference"))
            .with(config)
            .prepare();
    let separated =
        requires!(|b: i64, c: i64, a: i64| a <= b && c <= b.checked_sub(a).expect("difference"))
            .with(config)
            .prepare();
    for batch in [adjacent, separated] {
        assert_eq!(batch.generation, Some(Generation::Partial));
        let report = batch.run::<()>(|_| unreachable!());
        assert_eq!(report.status, Status::Error);
        assert_eq!((report.attempts, report.paths), (0, 0));
        assert!(report.error.unwrap().contains("difference"));
    }
    #[cfg(debug_assertions)]
    {
        let raw = requires!(|b: i64, c: i64, a: i64| a <= b && c <= b - a)
            .with(config)
            .prepare();
        assert!(raw.error.is_some());
        assert_eq!(raw.inputs().len(), 0);
    }
    let safe = requires!(
        |b: i64, c: i64, a: i64| a <= b && i128::from(c) <= i128::from(b) - i128::from(a)
    )
    .prepare();
    assert_eq!(safe.generation, Some(Generation::Direct));
    assert_eq!(safe.probes, 8);
    assert_eq!(safe.inputs().len(), 32);
    assert!(
        safe.inputs()
            .all(|&(b, c, a)| a <= b && i128::from(c) <= i128::from(b) - i128::from(a))
    );
}

#[test]
fn a_guard_cannot_hide_opposing_boundaries_in_a_partial_condition() {
    let config = Config {
        cases: 1,
        attempts: 1,
        ..Config::default()
    };
    let signed =
        requires!(|a: i64, b: i64| a == 500 && b.checked_sub(a).expect("signed underflow") != 0)
            .with(config)
            .prepare();
    let unsigned = requires!(|n: u64, paid: u64, returned: u64| n == 123
        && paid.checked_sub(returned).expect("unsigned underflow") == 0)
    .with(config)
    .prepare();
    for report in [
        signed.run::<()>(|_| unreachable!()),
        unsigned.run::<()>(|_| unreachable!()),
    ] {
        assert_eq!(report.generation, Some(Generation::Partial));
        assert_eq!(
            (report.status, report.attempts, report.paths),
            (Status::Error, 0, 0)
        );
        assert!(report.error.unwrap().contains("underflow"));
    }
    let maximum = requires!(
        |a: u8, b: u8, _c: u8, _d: u8, _e: u8, _f: u8, _g: u8, _h: u8| a == 5 && b.count_ones() < 8
    )
    .with(config)
    .prepare();
    assert_eq!(
        (maximum.probes, maximum.attempts, maximum.inputs().len()),
        (20, 1, 1)
    );
}

#[test]
fn nonadjacent_unsigned_operands_and_lengths_are_probed_independently() {
    let config = Config {
        cases: 1,
        attempts: 1,
        ..Config::default()
    };
    let numbers =
        requires!(|a: u64, _middle: u8, b: u64| a.checked_sub(b).expect("underflow") == 0)
            .with(config)
            .prepare();
    assert_eq!((numbers.attempts, numbers.inputs().len()), (0, 0));
    assert!(numbers.error.unwrap().contains("underflow"));
    let slices =
        requires!(
            |a: &[u8], _middle: u8, b: &[u8]| a.len().checked_sub(b.len()).expect("length") == 0
        )
        .with(config)
        .prepare();
    assert_eq!((slices.attempts, slices.inputs().len()), (0, 0));
    assert!(slices.error.unwrap().contains("length"));
}

#[test]
fn shrinking_recomputes_dependent_fields_and_replay_uses_the_saved_input() {
    let cases = || requires!(|x: u64, y: u64| x > 0 && x < 10_000 && y == 10_000 - x);
    let batch = cases().seed(77).prepare();
    let start = |&(x, y): &(u64, u64)| {
        assert_eq!(x + y, 10_000);
        if x == 1 { Bits::new(&x) } else { Bits::bad(&x) }
    };
    let report = batch.check("split", start, Bits::snapshot);
    assert_eq!(report, batch.check("split", start, Bits::snapshot));
    assert_eq!(report.status, Status::Failed);
    let original = report.first_failure.unwrap();
    let reduced = report.shrunk.unwrap();
    assert_eq!(
        (original.input(), reduced.input()),
        (&(9999, 1), &(2, 9998))
    );
    assert_eq!(original.kind(), reduced.kind());
    assert!(!original.is_shrunk() && reduced.is_shrunk());
    type Split = ModelFailure<(u64, u64), Bits, (u64, usize, u64)>;
    for record in [original, reduced] {
        let saved = Split::decode(&record.encode().unwrap()).unwrap();
        assert_eq!(saved, record);
        assert_eq!(cases().accepts(saved.input()), Ok(true));
        let changed = requires!(|x: u64, y: u64| x == y);
        assert_eq!(changed.accepts(saved.input()), Ok(false));
        saved
            .replay_for("split", record.input(), start, Bits::snapshot)
            .unwrap();
        assert!(matches!(
            saved.replay_for("split", &(2, 2), start, Bits::snapshot),
            Err(ReplayError::Input)
        ));
    }
}

#[test]
fn validating_a_record_reuses_predicates_without_running_generators() {
    let fixed = Cases::fixed([2, 4]).requires(|&n| n != 2);
    assert_eq!(fixed.accepts(&2), Ok(false));
    assert_eq!(fixed.accepts(&3), Ok(false));
    assert_eq!(fixed.accepts(&4), Ok(true));
    let generated = Cases::<u64>::generate(|_| unreachable!())
        .seed(Seed::Random)
        .requires(|&n| {
            assert_ne!(n, 0);
            n < 10
        });
    assert_eq!(generated.accepts(&9), Ok(true));
    assert!(generated.accepts(&0).is_err());
}

#[test]
fn panicking_on_a_shrink_candidate_keeps_the_original_and_reports_an_error() {
    let report = Cases::generate(|g| 20 + g.number(40))
        .requires(|&n| {
            assert_ne!(n, 21);
            true
        })
        .with(Config {
            cases: 2,
            attempts: 2,
            ..Config::default()
        })
        .check(
            "bits",
            |n| if *n == 20 { Bits::new(n) } else { Bits::bad(n) },
            Bits::snapshot,
        );
    assert_eq!(report.status, Status::Error);
    assert!(report.error.unwrap().contains("precondition panicked"));
    assert_eq!(report.first_failure.unwrap().input(), &60);
    assert!(report.shrunk.is_none());
}
