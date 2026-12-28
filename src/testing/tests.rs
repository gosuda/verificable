//! The generator decides what a passing test means, so check it directly.
use super::harness::{
    choices::{self, Hints, Shape, Source},
    rt::Arb,
};
use proptest::prelude::*;
use std::{
    collections::HashSet,
    sync::{
        Arc, Condvar, Mutex, RwLock,
        atomic::{AtomicBool, AtomicI16},
    },
};

const HINTS: Hints = Hints {
    numbers: &[0, 16, 1000, u64::MAX],
    texts: &["ok", "a b"],
};

fn show<T: Arb>(source: &mut Source) -> String {
    T::arb(source).show()
}

/// Any random value must come back from its own choices, or a replay token
/// would show another input than the one that failed.
fn round_trip<T: Arb>(seed: u64) -> Result<String, TestCaseError> {
    let mut random = Source::random(seed, HINTS);
    let value = show::<T>(&mut random);
    let choices = random.choices();
    let mut replay = Source::replay(choices.clone());
    prop_assert_eq!(&show::<T>(&mut replay), &value);
    prop_assert_eq!(replay.choices(), choices.clone());
    let mut resumed = Source::resume(choices.clone(), seed ^ 1, HINTS);
    prop_assert_eq!(&show::<T>(&mut resumed), &value);
    prop_assert_eq!(resumed.choices(), choices);
    Ok(value)
}

proptest! {
    #[test]
    fn every_type_replays(seed: u64) {
        round_trip::<(u8, u16, u32, u64)>(seed)?;
        round_trip::<(i8, i16, i32, i64)>(seed)?;
        round_trip::<(usize, isize, u128, i128)>(seed)?;
        round_trip::<(bool, char, (), String)>(seed)?;
        round_trip::<(f32, f64)>(seed)?;
        round_trip::<Vec<Option<(u8, String)>>>(seed)?;
        round_trip::<Result<Box<i64>, [u8; 3]>>(seed)?;
        round_trip::<(std::cell::Cell<u8>, std::cell::RefCell<Vec<i8>>)>(seed)?;
        round_trip::<(Arc<Mutex<u8>>, RwLock<bool>, AtomicI16, AtomicBool)>(seed)?;
        round_trip::<(Condvar, Mutex<u8>)>(seed)?;
    }

    #[test]
    fn tokens_round_trip(choices: Vec<u64>) {
        prop_assert_eq!(choices::decode(&choices::encode(&choices)), Some(choices));
    }

    #[test]
    fn arbitrary_tokens_never_panic(text in "(v1-)?[0-9a-fg+é]{0,24}") {
        if let Some(choices) = choices::decode(&text) {
            // Leading zero groups are accepted, so compare the choices.
            prop_assert_eq!(choices::decode(&choices::encode(&choices)), Some(choices));
        }
    }

    #[test]
    fn arbitrary_choices_build_a_value(choices: Vec<u64>) {
        let mut source = Source::replay(choices);
        let value = show::<Vec<(char, i16, Option<f64>)>>(&mut source);
        let mut again = Source::replay(source.choices());
        prop_assert_eq!(show::<Vec<(char, i16, Option<f64>)>>(&mut again), value);
    }

    #[test]
    fn simpler_variants_are_strictly_simpler(choices in prop::collection::vec(any::<u64>(), 0..12)) {
        let size = |c: &[u64]| (c.len(), c.to_vec());
        for variant in choices::simpler(&choices) {
            let shorter = variant.len() < choices.len();
            let smaller = variant.iter().zip(&choices).all(|(a, b)| a <= b);
            prop_assert!(shorter || smaller && size(&variant) < size(&choices));
        }
    }

    #[test]
    fn a_single_bound_shrinks_to_the_bound(bound: u32, seed: u64) {
        let fails = |c: &[u64]| u32::arb(&mut Source::replay(c.to_vec())) >= bound;
        let start = vec![u64::from(bound) + (seed % (u64::from(u32::MAX - bound) + 1))];
        prop_assert_eq!(choices::shrink(start, 20_000, fails), (vec![u64::from(bound)], true));
    }

    #[test]
    fn draws_stay_in_range(seed: u64, max: u64) {
        let mut source = Source::random(seed, HINTS);
        for shape in [Shape::Independent, Shape::Ascending(3), Shape::Runs(None)] {
            source.shape = shape;
            for _ in 0..20 {
                prop_assert!(source.number(max) <= max);
            }
        }
    }
}

#[test]
fn a_vector_shrinks_to_the_failing_element() {
    let build = |c: &[u64]| Vec::<u8>::arb(&mut Source::replay(c.to_vec()));
    let mut found = 0;
    for seed in 0..200 {
        let mut source = Source::random(seed, HINTS);
        let value = Vec::<u8>::arb(&mut source);
        if value.iter().any(|b| *b >= 100) {
            let fails = |c: &[u64]| build(c).iter().any(|b| *b >= 100);
            let (choices, done) = choices::shrink(source.choices(), 20_000, fails);
            assert!(done);
            assert_eq!(build(&choices), [100]);
            found += 1;
        }
    }
    assert!(found > 50, "only {found} of 200 inputs had a large element");
}

#[test]
fn shrinking_stops_at_the_attempt_limit() {
    let (choices, done) = choices::shrink(vec![1000], 3, |c| c.first() > Some(&10));
    assert!(!done && choices[0] < 1000);
}

fn all<T: Arb>(limit: usize) -> Option<HashSet<String>> {
    let count = choices::enumerate(&[], limit, |s| drop(T::arb(s)))?.len();
    let values: HashSet<_> = choices::enumerate(&[], limit, |s| drop(T::arb(s)))?
        .into_iter()
        .map(|c| show::<T>(&mut Source::replay(c)))
        .collect();
    assert_eq!(values.len(), count, "an input was counted twice");
    Some(values)
}

#[test]
fn enumeration_covers_small_types_completely() {
    let expected = |range: std::ops::RangeInclusive<i32>| range.map(|n| n.to_string()).collect();
    assert_eq!(all::<u8>(1000), Some(expected(0..=255)));
    assert_eq!(all::<i8>(1000), Some(expected(-128..=127)));
    assert_eq!(all::<i16>(70_000), Some(expected(-32768..=32767)));
    assert_eq!(all::<(bool, Option<bool>)>(6).unwrap().len(), 6);
    assert_eq!(all::<(bool, Option<bool>)>(5), None);
    assert_eq!(all::<()>(1).unwrap().len(), 1);
    assert_eq!(all::<Vec<u8>>(10_000), None);
}

/// Loops often fail only at a bound, on sorted data or on a long run.
#[test]
fn generation_reaches_the_inputs_that_loops_depend_on() {
    let inputs: Vec<Vec<u8>> = (0..1000)
        .map(|seed| Vec::arb(&mut Source::random(seed, HINTS)))
        .collect();
    let count = |test: &dyn Fn(&[u8]) -> bool| inputs.iter().filter(|v| test(v)).count();
    let sorted = |v: &[u8]| v.len() >= 5 && v.windows(2).all(|w| w[0] <= w[1]);
    let run = |v: &[u8]| v.windows(17).any(|w| w.iter().all(|b| *b == w[0]));
    assert!(count(&|v| v.is_empty()) >= 20);
    assert!(count(&|v| v.len() == 16 || v.len() == 17) >= 20);
    assert!(count(&sorted) >= 50);
    assert!(count(&run) >= 5);
    assert!(count(&|v| v.contains(&255)) >= 50);
}
