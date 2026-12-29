//! Generate a batch per test so the scheduler can try every order for each input.
use super::batch::{self, Input};
use proptest::{collection::vec, prelude::*, test_runner::RngSeed};
use serde_json::Value;
use verificable::testing::schedule::lean::{Error, Recording};

fn check((method, funds, a, b): Input<'_>, paths: &[Recording]) {
    // Buyers that cannot afford their request finish at the load. Otherwise
    // they have a second operation. A CAS retry follows the other buyer's exit.
    let affordable = [a <= funds, b <= funds];
    let expected = match (method, affordable) {
        ("mutex", _) | (_, [false, false]) => 2,
        (_, [true, true]) => 6,
        _ => 3,
    };
    assert_eq!(paths.len(), expected);
    let mut ever_paid = [false; 2];
    for path in paths {
        assert_eq!(path.states().len(), path.choices().len() + 1);
        let last = path.states().last().unwrap();
        let end: Value = serde_json::from_str(last).unwrap();
        let paid = ["A", "B"].map(|id| end[id]["approved"].as_bool().unwrap());
        for i in 0..2 {
            ever_paid[i] |= paid[i];
        }
        let total = u128::from(a) * u128::from(paid[0]) + u128::from(b) * u128::from(paid[1]);
        assert_eq!(batch::approved(last).unwrap(), total);
        let balance = end["balance"].as_u64().unwrap();
        assert_eq!(
            path.failed(),
            total + u128::from(balance) != u128::from(funds)
        );
        if method != "split" {
            assert_eq!(
                paid == [true, true],
                u128::from(a) + u128::from(b) <= u128::from(funds)
            );
        }
    }
    assert_eq!(ever_paid, affordable);
    // A stale store loses a debit only if the earlier store actually spent money.
    let lost = if method == "split" && affordable == [true, true] {
        2 * (usize::from(a > 0) + usize::from(b > 0))
    } else {
        0
    };
    assert_eq!(paths.iter().filter(|path| path.failed()).count(), lost);
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 1,
        rng_seed: RngSeed::Fixed(0x005e_ed4e_4154),
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    #[ignore = "requires the pinned Lean toolchain"]
    fn all_orders_for_generated_refunds(generated in vec((any::<u64>(), any::<u64>(), any::<u64>()), 128)) {
        let max = u64::MAX;
        let boundaries = [
            (10000, 7000, 7000), (10000, 7000, 3000), (0, 0, 0), (0, 1, max),
            (max, 0, max), (max, max, 0), (max, max - 1, 1), (max, max, 1),
            (max, max, max), (0, 0, max), (0, max, 0), (10000, 7000, 7000),
        ];
        let inputs: Vec<_> = boundaries.into_iter().chain(generated).flat_map(|(funds, a, b)| {
            ["split", "cas", "mutex"].map(|m| (m, funds, a, b))
        }).collect();
        let results = batch::explore(&inputs).unwrap();
        prop_assert_eq!(results.len(), inputs.len());
        for (&input, paths) in inputs.iter().zip(&results) {
            check(input, paths);
        }
    }
}

#[test]
#[ignore = "requires the pinned Lean toolchain"]
fn replay_wide_failure_and_reject_changed_requests_even_if_both_decline() {
    let wide = ("split", u64::MAX, u64::MAX, u64::MAX);
    let declined = ("split", 0, 1, 2);
    let paths = batch::explore(&[wide, declined]).unwrap();
    let failure = paths[0].iter().find(|path| path.failed()).unwrap();
    let replay = batch::replay(wide, &failure.encode()).unwrap();
    assert_eq!(replay, *failure);
    assert_eq!(
        batch::approved(replay.states().last().unwrap()).unwrap(),
        36_893_488_147_419_103_230
    );
    let stale = batch::replay(("split", 0, 2, 1), &paths[1][0].encode()).unwrap_err();
    assert!(matches!(stale.downcast_ref::<Error>(), Some(Error::Stale)));
}
