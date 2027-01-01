// The generated runtime embeds just this module. It must also compile in
// isolation with `rustc --edition=2024 --test tests/search_guide.rs`.
#![forbid(unsafe_code)]

#[path = "../src/testing/search/guide.rs"]
mod guide;
use guide::Guide;

#[test]
fn only_passing_nonempty_tapes_can_guide_and_ties_keep_the_first() {
    let mut guide = Guide::default();
    assert_eq!(guide.propose(), None);
    guide.observe(&[90, 99], i128::MAX, false);
    guide.observe(&[], i128::MAX, true);
    assert_eq!(guide.propose(), None);

    guide.observe(&[1, 2], i128::MIN, true);
    guide.observe(&[3, 4], i128::MIN, true);
    assert_eq!(guide.propose(), Some(vec![0, 2]));
    // The proposal was rejected. No observation is available.
    assert_eq!(guide.propose(), None);
    guide.observe(&[5, 6], -1, true);
    guide.observe(&[7, 8], i128::MAX, false);
    assert_eq!(guide.propose(), Some(vec![5, 0]));
    guide.observe(&[9, 10], i128::MAX, true);
    assert_eq!(guide.propose(), None);
    assert_eq!(guide.propose(), Some(vec![u64::MAX, 10]));
}

#[test]
fn feedback_finds_an_interior_value_without_knowing_the_bound() {
    let mut guide = Guide::default();
    let score = |n: u64| -i128::from(n.abs_diff(913));
    for n in [0, 1023] {
        guide.observe(&[n], score(n), true);
    }
    for _ in 0..24 {
        let proposal = guide.propose().unwrap();
        let n = proposal[0].min(1023);
        if n == 913 {
            return;
        }
        guide.observe(&[n], score(n), true);
        assert_eq!(guide.propose(), None);
    }
    panic!("missed the interior target");
}

#[test]
fn proposals_change_one_word_and_leave_a_slot_for_ordinary_draws() {
    let mut guide = Guide::default();
    let edges = [0, 1, u64::MAX - 1, u64::MAX, 1 << 63];
    for i in 0..1500 {
        let input = &edges[..if i < 1000 {
            edges.len()
        } else {
            i % edges.len() + 1
        }];
        guide.observe(input, i as i128, true);
        let proposal = guide.propose().unwrap();
        assert_eq!(proposal.len(), input.len());
        assert_eq!(
            proposal.iter().zip(input).filter(|(a, b)| a != b).count(),
            1
        );
        assert_eq!(guide.propose(), None);
    }
}
