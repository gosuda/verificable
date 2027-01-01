use super::{Access, Journal, SnapshotError};
use crate::testing::history::Verdict;
use std::collections::BTreeMap;

fn state(mask: u8) -> BTreeMap<u8, bool> {
    [(0, mask & 1 != 0), (1, mask & 2 != 0)].into()
}

// Transaction i begins at event 2*i and ends at event 2*i+1. Each one
// reads both bits and stages a write of true to a single bit. Supply
// arbitrary replies, including ones the store could never produce.
fn journal(
    events: [usize; 4],
    keys: [u8; 2],
    applied: [bool; 2],
    reads: [u8; 2],
) -> Journal<u8, bool> {
    let mut log = Journal::new(state(0));
    for event in events {
        let i = event / 2;
        if event % 2 == 0 {
            assert_eq!(log.begin(), i);
        } else {
            log.finish(
                i,
                vec![
                    Access::Read(0),
                    Access::Read(1),
                    Access::Write(keys[i], true),
                ],
                state(reads[i]).into_values().map(Some).collect(),
                applied[i],
            );
        }
    }
    log
}

#[test]
fn both_checks_match_all_read_pairs_write_sets_and_final_bit_patterns() {
    let mut count = 0;
    // IDs follow begin order. The two calls either do not overlap or
    // overlap with the first or the second call finishing first.
    for events in [[0, 1, 2, 3], [0, 2, 1, 3], [0, 2, 3, 1]] {
        let overlap = events[1] == 2;
        for keys in [[0, 0], [0, 1], [1, 0], [1, 1]] {
            for flags in 0..4 {
                let applied = [flags & 1 != 0, flags & 2 != 0];
                let [a, b] = [0, 1].map(|i| if applied[i] { 1 << keys[i] } else { 0 });
                for pair in 0..16 {
                    let reads = [pair & 3, pair >> 2];
                    let log = journal(events, keys, applied, reads);
                    for last in 0..4 {
                        let correct_state = last == a | b;
                        let forward = correct_state && reads == [0, a];
                        let reverse = correct_state && overlap && reads == [b, 0];
                        match log.serializable(state(last), 4).verdict {
                            Verdict::Witness(order) if order == [0, 1] => assert!(forward),
                            Verdict::Witness(order) if order == [1, 0] => assert!(reverse),
                            Verdict::Violation(_) => assert!(!forward && !reverse),
                            other => panic!("unexpected verdict {other:?}"),
                        }
                        let snapshot = if overlap {
                            correct_state && reads == [0, 0] && a & b == 0
                        } else {
                            forward
                        };
                        assert_eq!(log.snapshot(state(last)).is_ok(), snapshot);
                        count += 1;
                    }
                }
            }
        }
    }
    assert_eq!(count, 3 * 4 * 4 * 16 * 4);
}

#[test]
fn snapshot_diagnostics_distinguish_future_reads_double_writes_and_lost_updates() {
    let events = [0, 2, 1, 3];
    let future = journal(events, [0, 1], [true, true], [0, 1]);
    assert_eq!(
        future.snapshot(state(3)),
        Err(SnapshotError::Reads {
            id: 1,
            expected: vec![Some(false), Some(false)],
            observed: vec![Some(true), Some(false)],
        })
    );
    let both = journal(events, [1, 1], [true, true], [0, 0]);
    assert_eq!(
        both.snapshot(state(2)),
        Err(SnapshotError::WriteConflict {
            first: 0,
            second: 1,
            key: 1
        })
    );
    let lost = journal(events, [0, 1], [true, true], [0, 0]);
    assert_eq!(
        lost.snapshot(state(1)),
        Err(SnapshotError::FinalState {
            expected: state(3),
            observed: state(1)
        })
    );
}
