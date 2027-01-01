#![cfg(feature = "tokio")]

include!("../examples/transactions.rs");

use std::{cell::RefCell, rc::Rc};
use verificable::testing::{
    cases::{Failure, ReplayError},
    schedule::{self, Model, Outcome},
};

// There are two serial orders. In all four overlapping begin/end orders
// both transactions see zero, with either one finishing first. Enumerate
// these results directly without versions or a transaction implementation.
fn possible((limit, amounts): Input, level: Isolation) -> Vec<Refunds> {
    let mut outcomes = Vec::new();
    for [first, second] in [[0, 1], [1, 0]] {
        let mut serial = Refunds {
            attempts: [([0; 2], None); 2],
            paid: [0; 2],
            serializable: true,
        };
        let mut remaining = limit;
        for i in [first, second] {
            serial.attempts[i].0 = serial.paid;
            if amounts[i] <= remaining {
                remaining -= amounts[i];
                serial.paid[i] = amounts[i];
                serial.attempts[i].1 = Some(Commit::Committed);
            }
        }
        outcomes.push(serial);

        let fits = amounts.map(|amount| amount <= limit);
        let both = fits == [true, true];
        let mut overlap = Refunds {
            attempts: fits.map(|approve| ([0; 2], approve.then_some(Commit::Committed))),
            paid: [0, 1].map(|i| if fits[i] { amounts[i] } else { 0 }),
            // A zero payment can come first without changing the next read.
            serializable: !both || amounts.contains(&0),
        };
        if both && level == Isolation::Serializable {
            overlap.paid[second] = 0;
            overlap.attempts[second].1 = Some(Commit::Rejected);
            overlap.serializable = true;
        }
        outcomes.push(overlap);
    }
    outcomes
}

#[test]
fn small_refund_cases_match_independent_orders_in_both_directions() {
    for level in [Isolation::Serializable, Isolation::Snapshot] {
        for limit in [0, 1, 2, 3, 100, u32::MAX] {
            for a in [0, 1, 2, 3, 70, u32::MAX] {
                for b in [0, 1, 2, 3, 70, u32::MAX] {
                    let input = (limit, [a, b]);
                    let expected = possible(input, level);
                    let actual = Rc::new(RefCell::new(Vec::new()));
                    let search = schedule::explore(|| {
                        let actual = actual.clone();
                        sim::Runtime::new(async move {
                            let result = refunds(input, level).await?;
                            actual.borrow_mut().push(result);
                            Ok(())
                        })
                    });
                    assert!(search.exhaustive(), "{search:?}");
                    assert_eq!(search.failures, 0, "{search:?}");
                    let actual = actual.borrow();
                    assert_eq!(actual.len(), search.paths);
                    for outcome in actual.iter() {
                        assert!(
                            expected.contains(outcome),
                            "unexpected {outcome:?} for {level:?} {input:?}"
                        );
                    }
                    for outcome in expected {
                        assert!(
                            actual.contains(&outcome),
                            "missing {outcome:?} for {level:?} {input:?}"
                        );
                    }
                }
            }
        }
    }
}

// Cases saves the first failing path and any smaller failure. Also compare
// every failure visited by the scheduler with a fresh exact replay.
struct Recorded {
    runtime: sim::Runtime,
    states: Vec<sim::State>,
}

impl Model for Recorded {
    type Id = sim::Step;
    type Failure = sim::Failure;

    fn prepare(&mut self) -> Result<(), Self::Failure> {
        self.states.push(self.runtime.state());
        let result = self.runtime.prepare();
        self.states.push(self.runtime.state());
        result
    }

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        self.runtime.runnable()
    }

    fn step(&mut self, id: Self::Id) -> Result<(), Self::Failure> {
        let result = self.runtime.step(id);
        self.states.push(self.runtime.state());
        result
    }
}

fn check_replays(
    runtime: impl Fn() -> sim::Runtime,
    expected: &str,
    paths: usize,
    failures: usize,
) {
    let start = || Recorded {
        runtime: runtime(),
        states: Vec::new(),
    };
    let mut replayed = 0;
    let search = schedule::explore_with(&start, |original, path| {
        if let Outcome::Failed(reason) = &path.outcome {
            assert_eq!(reason, &sim::Failure::Root(expected.into()));
            assert!(
                path.trace
                    .iter()
                    .any(|d| matches!(d.chosen, sim::Step::Choose { .. }))
            );
            let mut fresh = start();
            let replay = schedule::replay(&mut fresh, &path.trace);
            assert_eq!(replay, *path);
            assert_eq!(fresh.states, original.states);
            replayed += 1;
        }
    });
    assert!(search.exhaustive());
    assert_eq!(
        (search.paths, search.failures, replayed),
        (paths, failures, failures)
    );
}

#[test]
fn both_failures_replay_with_all_their_decisions_and_observations() {
    main().unwrap();
    check_replays(
        || sim::Runtime::new(check_cap((100, [70, 70]), Isolation::Snapshot)),
        "limit=100 paid=140",
        33,
        30,
    );
    check_replays(
        || sim::Runtime::new(check_retry((7, 70), false)),
        "request=7 expected=70 paid=140",
        2,
        1,
    );
}

#[test]
fn a_saved_double_payment_is_bound_to_the_input_and_unknown_marker() {
    let input = (7, 70);
    let start = |&request: &retry::Request| sim::Runtime::new(check_retry(request, false));
    let report = Cases::fixed([input]).check("retry", start, sim::Runtime::state);
    type Saved = Failure<retry::Request, sim::Step, sim::Failure, sim::State>;
    let failure = report.first_failure.unwrap();
    let saved = Saved::decode(&failure.encode().unwrap()).unwrap();
    saved
        .replay_for("retry", &input, start, sim::Runtime::state)
        .unwrap();
    assert!(saved.states().iter().flat_map(|s| &s.events).any(|event| {
        matches!(event, sim::Event::Observed(text) if text == "history 1 Unknown { id: 1 }")
    }));
    assert!(matches!(
        saved.replay_for("retry", &(8, 70), start, sim::Runtime::state),
        Err(ReplayError::Input)
    ));
    let fixed = |&request: &retry::Request| sim::Runtime::new(check_retry(request, true));
    assert!(matches!(
        saved.replay("retry", fixed, sim::Runtime::state),
        Err(ReplayError::Outcome)
    ));
}
