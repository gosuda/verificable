use verificable::testing::history::{Conflict, History, Verdict};

const IDS: [u64; 3] = [u64::MAX, 0, 5];
const ORDERS: [[usize; 3]; 6] = [
    [0, 1, 2],
    [0, 2, 1],
    [1, 0, 2],
    [1, 2, 0],
    [2, 0, 1],
    [2, 1, 0],
];

// Event 2*i invokes i, event 2*i+1 returns. Enumerate every timeline
// subject only to each return following its own invocation.
fn timelines(events: &mut Vec<usize>, visit: &mut impl FnMut(&[usize])) {
    if events.len() == 6 {
        visit(events);
        return;
    }
    for e in 0..6 {
        if events.contains(&e) || (e % 2 == 1 && !events.contains(&(e - 1))) {
            continue;
        }
        events.push(e);
        timelines(events, visit);
        events.pop();
    }
}

fn bit(bits: u8, i: usize) -> bool {
    bits & (1 << i) != 0
}

// Independent oracle for a one-bit swap register. For each full permutation
// check every ordered pair directly, then read the reply off the prior write.
fn legal(events: &[usize], inputs: u8, replies: u8) -> Vec<([u64; 3], bool)> {
    let time = |e| events.iter().position(|&x| x == e).unwrap();
    ORDERS
        .into_iter()
        .filter(|&[a, b, c]| {
            [(a, b), (a, c), (b, c)]
                .into_iter()
                .all(|(x, y)| time(2 * x) < time(2 * y + 1))
                && !bit(replies, a)
                && bit(replies, b) == bit(inputs, a)
                && bit(replies, c) == bit(inputs, b)
        })
        .map(|order| (order.map(|i| IDS[i]), bit(inputs, order[2])))
        .collect()
}

#[test]
fn all_three_swap_histories_agree_with_full_permutations() {
    let mut count = 0;
    timelines(&mut Vec::new(), &mut |events| {
        for inputs in 0..8 {
            for replies in 0..8 {
                let mut history = History::new();
                for e in events {
                    let i = e / 2;
                    if e % 2 == 0 {
                        history.invoke(IDS[i], bit(inputs, i));
                    } else {
                        history.respond(IDS[i], bit(replies, i));
                    }
                }
                let legal = legal(events, inputs, replies);
                for final_bit in [false, true] {
                    let check = |budget| {
                        history.check(false, final_bit, budget, |state, &input| {
                            Ok(std::mem::replace(state, input))
                        })
                    };
                    // At most 3 + 3*2 + 3*2*1 model calls.
                    let result = check(15);
                    let explains = |order: &[u64], last| {
                        legal
                            .iter()
                            .any(|(ids, state)| ids == order && *state == last)
                    };
                    match &result.verdict {
                        Verdict::Witness(order) => {
                            assert!(explains(order, final_bit))
                        }
                        Verdict::Violation(Conflict::FinalState {
                            order,
                            expected,
                            observed,
                        }) => {
                            assert_eq!(*observed, final_bit);
                            assert!(explains(order, *expected));
                            assert!(legal.iter().all(|(_, state)| *state != final_bit));
                        }
                        Verdict::Violation(Conflict::Responses { mismatches, .. }) => {
                            assert!(legal.is_empty());
                            assert!(!mismatches.is_empty());
                        }
                        other => panic!("unexpected {other:?} for {history:?}"),
                    }
                    assert_eq!(check(result.attempts - 1).verdict, Verdict::Exhausted);
                    count += 1;
                }
            }
        }
    });
    assert_eq!(count, 90 * 8 * 8 * 2);
}
