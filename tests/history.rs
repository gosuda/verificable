#[cfg(not(feature = "tokio"))]
#[path = "../cases/refund_history.rs"]
mod rule;
#[cfg(feature = "tokio")]
use simulation::sequential as rule;

use verificable::testing::history::{Conflict, Event, History, Mismatch, RecordError, Verdict};

#[path = "history/enumeration.rs"]
mod enumeration;
#[cfg(feature = "tokio")]
#[path = "history/simulation.rs"]
mod simulation;

type Refunds = History<u32, bool>;

fn model(balance: &mut u32, &amount: &u32) -> Result<bool, String> {
    Ok(rule::refund(balance, amount))
}

fn buyers(first: bool, second: bool) -> Refunds {
    let mut history = History::new();
    history.invoke(8, 7_000);
    history.invoke(2, 7_000);
    history.respond(8, first);
    history.respond(2, second);
    history
}

#[test]
fn the_sequential_model_selects_one_unconditional_contract() {
    let scan = verificable::scan(include_str!("../cases/refund_history.rs"), None).unwrap();
    assert_eq!(scan.scope, verificable::Scope::File);
    assert!(scan.blockers.is_empty() && scan.excluded.is_empty());
    assert_eq!(scan.targets.len(), 1);
    let target = &scan.targets[0];
    assert_eq!(target.name, "refund");
    assert_eq!(target.mode, verificable::Mode::Contracts);
    assert!(!target.requires);
}

#[test]
fn refund_approves_exactly_positive_requests_covered_by_the_balance() {
    for (initial, amount, approved, remaining) in [
        (10_000, 7_000, true, 3_000),
        (3_000, 7_000, false, 3_000),
        (3_000, 3_000, true, 0),
        (0, 1, false, 0),
        (1, 0, false, 1),
        (0, 0, false, 0),
        (u32::MAX, u32::MAX, true, 0),
        (u32::MAX - 1, u32::MAX, false, u32::MAX - 1),
    ] {
        let mut balance = initial;
        let reply = rule::refund(&mut balance, amount);
        assert_eq!((reply, balance), (approved, remaining));
    }
}

#[test]
fn an_overlapping_call_can_take_effect_before_the_first_response() {
    let history = buyers(false, true);
    assert_eq!(
        history.events(),
        [
            Event::Invoke {
                id: 8,
                input: 7_000
            },
            Event::Invoke {
                id: 2,
                input: 7_000
            },
            Event::Respond {
                id: 8,
                response: false
            },
            Event::Respond {
                id: 2,
                response: true
            },
        ]
    );
    let result = history.check(10_000, 3_000, 3, model);
    assert_eq!(result.attempts, 3);
    assert_eq!(result.verdict, Verdict::Witness(vec![2, 8]));
}

#[test]
fn a_response_before_the_next_invocation_forces_real_time_order() {
    let mut history = Refunds::new();
    history.invoke(8, 7_000);
    history.respond(8, false);
    history.invoke(2, 7_000);
    history.respond(2, true);
    let result = history.check(10_000, 3_000, 1, model);
    assert_eq!(result.attempts, 1);
    assert_eq!(
        result.verdict,
        Verdict::Violation(Conflict::Responses {
            prefix: vec![],
            mismatches: vec![Mismatch {
                id: 8,
                expected: true,
                observed: false
            }],
        })
    );
}

#[test]
fn the_first_dead_end_explains_all_eligible_responses() {
    let result = buyers(false, false).check(10_000, 10_000, 2, model);
    assert_eq!(result.attempts, 2);
    assert_eq!(
        result.verdict,
        Verdict::Violation(Conflict::Responses {
            prefix: vec![],
            mismatches: vec![
                Mismatch {
                    id: 8,
                    expected: true,
                    observed: false
                },
                Mismatch {
                    id: 2,
                    expected: true,
                    observed: false
                },
            ],
        })
    );
}

#[test]
fn two_approvals_can_hide_behind_the_expected_balance() {
    let history = buyers(true, true);
    for budget in 0..4 {
        let result = history.check(10_000, 3_000, budget, model);
        assert_eq!(result.attempts, budget);
        assert_eq!(result.verdict, Verdict::Exhausted);
    }
    let result = history.check(10_000, 3_000, 4, model);
    assert_eq!(result.attempts, 4);
    assert_eq!(
        result.verdict,
        Verdict::Violation(Conflict::Responses {
            prefix: vec![8],
            mismatches: vec![Mismatch {
                id: 2,
                expected: false,
                observed: true
            }],
        })
    );
}

#[test]
fn a_lost_update_has_correct_responses_but_the_wrong_final_state() {
    let result = buyers(true, true).check(14_000, 7_000, 4, model);
    assert_eq!(result.attempts, 4);
    assert_eq!(
        result.verdict,
        Verdict::Violation(Conflict::FinalState {
            order: vec![8, 2],
            expected: 0,
            observed: 7_000,
        })
    );
}

#[test]
fn backtrack_after_a_complete_order_with_the_wrong_state() {
    let mut history = History::new();
    history.invoke(0, 'a');
    history.invoke(1, 'b');
    history.respond(1, ());
    history.respond(0, ());
    let append = |s: &mut String, &c: &char| {
        s.push(c);
        Ok(())
    };
    let result = history.check(String::new(), "ba".into(), 4, append);
    assert_eq!(result.attempts, 4);
    assert_eq!(result.verdict, Verdict::Witness(vec![1, 0]));
}

#[test]
fn missing_and_malformed_evidence_never_reaches_the_model() {
    let check = |history: &Refunds| {
        let result = history.check(0, 0, 0, model);
        assert_eq!(result.attempts, 0);
        result.verdict
    };
    let invalid = |event, error| Verdict::Invalid {
        event,
        id: 7,
        error,
    };
    let mut history = Refunds::new();
    assert_eq!(check(&history), Verdict::Empty);
    history.invoke(7, 100);
    history.invoke(4, 100);
    assert_eq!(check(&history), Verdict::Pending(vec![4, 7]));
    history.respond(4, true);
    assert_eq!(check(&history), Verdict::Pending(vec![7]));
    history.invoke(7, 100);
    assert_eq!(
        check(&history),
        invalid(3, RecordError::DuplicateInvocation)
    );

    let mut unknown = Refunds::new();
    unknown.respond(7, false);
    unknown.invoke(7, 100);
    assert_eq!(check(&unknown), invalid(0, RecordError::UnknownCall));

    for repeat in [true, false] {
        let mut history = Refunds::new();
        history.invoke(7, 100);
        history.respond(7, true);
        let error = if repeat {
            history.invoke(7, 100);
            RecordError::DuplicateInvocation
        } else {
            history.respond(7, false);
            RecordError::DuplicateResponse
        };
        assert_eq!(check(&history), invalid(2, error));
    }
}

#[test]
fn a_model_error_on_the_second_branch_overrides_a_dead_end() {
    let mut history = Refunds::new();
    history.invoke(3, 1_000);
    history.respond(3, true);
    history.invoke(8, 7_000);
    history.invoke(2, 6_000);
    history.respond(8, true);
    history.respond(2, true);
    let result = history.check(11_000, 3_000, 4, |balance, amount| {
        if *balance == 10_000 && *amount == 6_000 {
            return Err("unsupported amount".into());
        }
        model(balance, amount)
    });
    assert_eq!(result.attempts, 4);
    assert_eq!(
        result.verdict,
        Verdict::ModelError {
            prefix: vec![3],
            id: 2,
            reason: "unsupported amount".into(),
        }
    );
}

#[test]
fn a_long_serial_history_spends_exactly_one_attempt_per_call() {
    let mut history = History::new();
    let ids: Vec<_> = (1..=4096u64).rev().collect();
    for &id in &ids {
        history.invoke(id, ());
        history.respond(id, id);
    }
    let result = history.check(4096u64, 0, ids.len(), |remaining, _| {
        let previous = *remaining;
        *remaining -= 1;
        Ok(previous)
    });
    assert_eq!(result.attempts, ids.len());
    assert_eq!(result.verdict, Verdict::Witness(ids));
}

#[test]
fn a_model_panic_cannot_establish_a_violation() {
    let result = buyers(true, true).check(10_000, 3_000, 4, |_, _| panic!("bad model"));
    assert_eq!(result.attempts, 1);
    assert!(matches!(result.verdict, Verdict::ModelError { id: 8, .. }));
}
