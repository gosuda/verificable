use verificable::testing::history::{Conflict, Event, History, RecordError, Resolution, Verdict};

fn debit(balance: &mut u32, &amount: &u32) -> Result<bool, String> {
    let approved = *balance >= amount;
    if approved {
        *balance -= amount;
    }
    Ok(approved)
}

#[test]
fn a_missing_return_stays_pending_until_explicitly_marked_unknown() {
    let mut log = History::new();
    log.invoke(8, 70);
    log.invoke(3, 40);
    log.unknown(8);
    let pending = log.check(100, 30, 0, debit);
    assert_eq!(pending.attempts, 0);
    assert_eq!(pending.verdict, Verdict::Pending(vec![3]));
    assert_eq!(log.resolutions(&pending.verdict), None);
    log.respond(3, false);
    assert_eq!(
        log.timeline().collect::<Vec<_>>(),
        [
            Event::Invoke { id: 8, input: &70 },
            Event::Invoke { id: 3, input: &40 },
            Event::Respond {
                id: 8,
                response: None
            },
            Event::Respond {
                id: 3,
                response: Some(&false)
            },
        ]
    );
    // Old callers can still exhaustively match the two kinds of event.
    let ids: Vec<_> = log
        .events()
        .iter()
        .map(|event| match event {
            Event::Invoke { id, .. } | Event::Respond { id, .. } => *id,
        })
        .collect();
    assert_eq!(ids, [8, 3, 3]);
    let result = log.check(100, 30, 2, debit);
    assert_eq!(result.verdict, Verdict::Witness(vec![8, 3]));
    assert_eq!(
        log.resolutions(&result.verdict),
        Some(vec![Resolution::Applied(8)])
    );
}

#[test]
fn an_unknown_can_apply_once_or_never_even_as_the_only_call() {
    let mut log = History::new();
    log.invoke(7, 20);
    log.unknown(7);
    assert_eq!(log.check(100, 100, 0, debit).verdict, Verdict::Exhausted);
    for (balance, order, choice) in [
        (80, vec![7], Resolution::Applied(7)),
        (100, vec![], Resolution::Skipped(7)),
    ] {
        let result = log.check(100, balance, 1, debit);
        assert_eq!(result.attempts, 1);
        assert_eq!(result.verdict, Verdict::Witness(order));
        assert_eq!(log.resolutions(&result.verdict), Some(vec![choice]));
    }
    assert!(matches!(
        log.check(100, 60, 1, debit).verdict,
        Verdict::Violation(Conflict::FinalState { .. })
    ));
}

#[test]
fn an_optional_response_of_none_is_known_and_cannot_be_skipped() {
    let mut log = History::new();
    log.invoke(1, ());
    log.unknown(1);
    log.invoke(2, ());
    log.respond(2, None::<u8>);
    assert_eq!(
        log.timeline().nth(3),
        Some(Event::Respond {
            id: 2,
            response: Some(&None)
        })
    );
    let result = log.check(0, 0, 3, |count, _| {
        *count += 1;
        Ok(None)
    });
    assert!(matches!(result.verdict, Verdict::Violation(_)));
}

#[test]
fn the_witness_resolves_multiple_unknowns_in_marker_order() {
    let mut log = History::new();
    log.invoke(1, 1);
    log.invoke(2, 2);
    log.unknown(2);
    log.unknown(1);
    let result = log.check(0, 1, 2, |total, n| {
        *total += n;
        Ok(())
    });
    assert_eq!(result.verdict, Verdict::Witness(vec![1]));
    assert_eq!(
        log.resolutions(&result.verdict),
        Some(vec![Resolution::Skipped(2), Resolution::Applied(1)])
    );
}

#[test]
fn an_unknown_ends_before_a_later_retry_and_cannot_move_past_it() {
    let mut log = History::new();
    log.invoke(1, 'a');
    log.unknown(1);
    log.invoke(2, 'b');
    log.respond(2, ());
    let check = |state: &str, budget| {
        log.check(String::new(), state.to_owned(), budget, |s, &x| {
            s.push(x);
            Ok(())
        })
    };
    assert_eq!(check("ab", 2).verdict, Verdict::Witness(vec![1, 2]));
    assert_eq!(check("b", 2).verdict, Verdict::Exhausted);
    let skipped = check("b", 3);
    assert_eq!(skipped.verdict, Verdict::Witness(vec![2]));
    assert_eq!(
        log.resolutions(&skipped.verdict),
        Some(vec![Resolution::Skipped(1)])
    );
    assert!(matches!(check("ba", 3).verdict, Verdict::Violation(_)));
}

#[test]
fn malformed_markers_report_the_full_log_offset_before_any_model_call() {
    let invalid = |log: &History<u32, bool>, event, error| {
        let report = log.check(0, 0, 0, debit);
        assert_eq!(report.attempts, 0);
        assert_eq!(
            report.verdict,
            Verdict::Invalid {
                event,
                id: 0,
                error
            }
        );
    };
    let mut unknown = History::new();
    unknown.unknown(0);
    invalid(&unknown, 0, RecordError::UnknownCall);
    for (first, second) in [(true, true), (true, false), (false, true)] {
        let mut log = History::new();
        log.invoke(0, 5);
        for marker in [first, second] {
            if marker {
                log.unknown(0);
            } else {
                log.respond(0, false);
            }
        }
        invalid(&log, 2, RecordError::DuplicateResponse);
    }
    let mut duplicate = History::new();
    duplicate.invoke(0, 5);
    duplicate.unknown(0);
    duplicate.invoke(0, 5);
    invalid(&duplicate, 2, RecordError::DuplicateInvocation);
}

#[test]
fn a_model_error_while_trying_an_unknown_still_stops_the_search() {
    let mut log = History::<_, bool>::new();
    log.invoke(9, ());
    log.unknown(9);
    let result = log.check((), (), 1, |_, _| Err("missing price".into()));
    assert_eq!(result.attempts, 1);
    assert_eq!(
        result.verdict,
        Verdict::ModelError {
            id: 9,
            prefix: vec![],
            reason: "missing price".into()
        }
    );
}

// Call i reads the next bit in a ring, then sets its own bit. The final
// mask identifies the exact subset that ran. Check each complete permutation
// directly, without using the search's eligibility or backtracking rules.
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];
const IDS: [u64; 3] = [3, u64::MAX, 0];

fn explanations(
    begin: [usize; 3],
    end: [usize; 3],
    replies: [Option<bool>; 3],
    mask: u8,
) -> Vec<Vec<u64>> {
    let ran = |i: usize| mask & (1 << i) != 0;
    if (0..3).any(|i| !ran(i) && replies[i].is_some()) {
        return Vec::new();
    }
    ORDERS
        .iter()
        .filter_map(|order| {
            let position = |i| order.iter().position(|&j| j == i).unwrap();
            for i in 0..3 {
                if !ran(i) {
                    continue;
                }
                let next = (i + 1) % 3;
                let expected = ran(next) && position(next) < position(i);
                if replies[i].is_some_and(|reply| reply != expected)
                    || (0..3).any(|j| ran(j) && end[i] < begin[j] && position(i) > position(j))
                {
                    return None;
                }
            }
            Some(order.iter().filter(|&&i| ran(i)).map(|&i| IDS[i]).collect())
        })
        .collect()
}

fn check_timeline(begin: [usize; 3], end: [usize; 3]) -> usize {
    let mut checked = 0;
    for code in 0..27 {
        let replies = [1, 3, 9].map(|place| [None, Some(false), Some(true)][code / place % 3]);
        let mut log = History::new();
        for t in 0..6 {
            if let Some(i) = begin.iter().position(|&s| s == t) {
                log.invoke(IDS[i], i);
            } else {
                let i = end.iter().position(|&e| e == t).unwrap();
                match replies[i] {
                    Some(result) => log.respond(IDS[i], result),
                    None => log.unknown(IDS[i]),
                }
            }
        }
        for mask in 0..8 {
            let valid = explanations(begin, end, replies, mask);
            let check = |budget| {
                log.check(0, mask, budget, |state, &i| {
                    let reply = *state & (1 << ((i + 1) % 3)) != 0;
                    *state |= 1 << i;
                    Ok(reply)
                })
            };
            // At most 3 + 3*2*2 + 3*2*2*2 transitions.
            let report = check(39);
            match report.verdict {
                Verdict::Witness(order) => assert!(valid.contains(&order)),
                Verdict::Violation(_) => assert!(valid.is_empty()),
                other => panic!("unexpected {other:?} for {log:?}"),
            }
            assert_eq!(check(report.attempts - 1).verdict, Verdict::Exhausted);
            checked += 1;
        }
    }
    checked
}

#[test]
fn all_three_call_timelines_agree_with_subsets_and_permutations() {
    let mut checked = 0;
    // Choose the three start positions and assign independent permutations
    // of IDs to the starts and ends. Discard returns before invocations.
    for slots in (0u8..64).filter(|bits| bits.count_ones() == 3) {
        for starts in ORDERS {
            for ends in ORDERS {
                let mut begin = [0; 3];
                let mut end = [0; 3];
                let mut starts = starts.into_iter();
                let mut ends = ends.into_iter();
                for t in 0..6 {
                    if slots & (1 << t) != 0 {
                        begin[starts.next().unwrap()] = t;
                    } else {
                        end[ends.next().unwrap()] = t;
                    }
                }
                if (0..3).any(|i| begin[i] > end[i]) {
                    continue;
                }
                checked += check_timeline(begin, end);
            }
        }
    }
    assert_eq!(checked, 90 * 27 * 8);
}
