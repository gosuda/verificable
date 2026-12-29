use crate::testing::{
    cases::{Cases, ReplayError, Status},
    schedule::{self, Mismatch, Outcome},
    sim::{self as tokio, Event, Failure, Runtime, Step},
};
use std::{
    cell::RefCell,
    future::{pending, poll_fn, ready},
    task::Poll,
};

fn both_ready() -> Runtime {
    Runtime::new(async {
        let (left, mut a) = tokio::sync::mpsc::channel(1);
        let (right, mut b) = tokio::sync::oneshot::channel();
        left.send(1).await.unwrap();
        right.send(2).unwrap();
        tokio::select! {
            Some(value) = a.recv() => {
                assert_eq!((value, b.try_recv()), (1, Ok(2)));
                Ok(())
            }
            Ok(value) = &mut b => {
                assert_eq!((value, a.try_recv()), (2, Ok(1)));
                Err("right won".into())
            }
        }
    })
}

#[test]
fn simultaneous_messages_have_two_recorded_and_replayable_winners() {
    let mut winners = vec![];
    let search = schedule::explore_with(both_ready, |model, run| {
        let mut choices = run.trace.iter().filter_map(|decision| {
            if let Step::Choose { branch, .. } = decision.chosen {
                assert_eq!(decision.runnable.len(), 2);
                Some(branch)
            } else {
                None
            }
        });
        let branch = choices.next().unwrap();
        assert_eq!(choices.next(), None);
        winners.push(branch);
        let expected = match branch {
            0 => Outcome::Complete,
            1 => Outcome::Failed(Failure::Root("right won".into())),
            _ => unreachable!(),
        };
        assert_eq!(run.outcome, expected);
        assert!(
            model
                .state()
                .events
                .contains(&Event::Observed(format!("select winner {branch}")))
        );
        let mut fresh = both_ready();
        assert_eq!(&schedule::replay(&mut fresh, &run.trace), run);
        assert_eq!(fresh.state(), model.state());
    });
    assert!(search.exhaustive());
    assert_eq!((search.paths, search.failures), (2, 1));
    assert_eq!(winners, [0, 1]);

    let mut trace = search.first_failure.unwrap().trace;
    trace
        .iter_mut()
        .find(|d| d.runnable.len() == 2)
        .unwrap()
        .runnable
        .pop();
    assert_eq!(
        schedule::replay(&mut both_ready(), &trace).outcome,
        Outcome::Diverged(Mismatch::RunnableChanged)
    );
}

#[test]
fn case_replay_rejects_a_different_winner_even_with_the_same_start_and_failure() {
    fn start(first: bool) -> Runtime {
        Runtime::new(async move {
            tokio::select! {
                biased;
                _ = ready(()), if first => (),
                _ = ready(()) => (),
            }
            Err("same error".into())
        })
    }
    let report = Cases::fixed([()]).check("select", |_| start(true), Runtime::state);
    assert_eq!((report.status, report.paths), (Status::Failed, 1));
    let bad = report.first_failure.unwrap();
    assert!(bad.trace().iter().any(|d| matches!(d.chosen, Step::Choose { branch: 0, .. })
        && d.runnable == [d.chosen]));
    bad.replay("select", |_| start(true), Runtime::state)
        .unwrap();
    assert!(matches!(
        bad.replay("select", |_| start(false), Runtime::state),
        Err(ReplayError::States)
    ));
}

#[test]
fn a_wake_starts_a_fresh_round_without_recreating_branches() {
    fn branch(log: &RefCell<Vec<u8>>, id: u8) -> impl Future<Output = u8> {
        let mut first = true;
        poll_fn(move |cx| {
            log.borrow_mut().push(id);
            if std::mem::take(&mut first) {
                cx.waker().wake_by_ref();
                Poll::Pending
            } else {
                Poll::Ready(id)
            }
        })
    }
    let search = schedule::explore_with(
        || {
            Runtime::new(async {
                let log = RefCell::new(vec![]);
                let winner = tokio::select! {
                    id = branch(&log, 0) => id,
                    id = branch(&log, 1) => id,
                    _ = pending::<()>() => unreachable!(),
                };
                let log = log.into_inner();
                assert_eq!(log.len(), 3);
                assert_ne!(log[0], log[1]);
                assert_eq!(log[2], winner);
                tokio::observe(format!("{log:?}"));
                Ok(())
            })
        },
        |model, run| {
            let choices = run
                .trace
                .iter()
                .filter_map(|d| match d.chosen {
                    Step::Choose { branch, .. } => Some(branch),
                    _ => None,
                })
                .collect::<Vec<_>>();
            assert_eq!(choices.len(), 2);
            let first = u8::from(choices[0] == 1);
            let winner = u8::from(choices[1] == 1);
            let order = [first, 1 - first, winner];
            assert!(
                model
                    .state()
                    .events
                    .contains(&Event::Observed(format!("{order:?}")))
            );
        },
    );
    assert!(search.exhaustive());
    assert_eq!((search.paths, search.failures), (9, 0));
}

#[test]
fn a_select_without_a_wake_stays_blocked() {
    let mut model = Runtime::new(async {
        let (tx, mut rx) = tokio::sync::mpsc::channel::<u8>(1);
        tokio::select! {
            _ = rx.recv() => (),
            _ = pending::<()>() => (),
            else => panic!("pending is not disabled"),
        }
        drop(tx);
        Ok(())
    });
    let run = schedule::run(&mut model, 1, 12);
    assert_eq!(run.outcome, Outcome::Blocked);
    assert_eq!(
        run.trace
            .iter()
            .filter(|d| matches!(d.chosen, Step::Choose { .. }))
            .count(),
        1
    );
}

#[test]
fn all_disabled_without_else_is_a_failure() {
    let mut model = Runtime::new(async {
        tokio::select! {
            Some(_) = ready(None::<u8>) => (),
            _ = ready(()), if false => (),
        }
        Ok(())
    });
    let run = schedule::run(&mut model, 0, 12);
    assert!(matches!(
        run.outcome,
        Outcome::Failed(Failure::Panic { message, .. })
            if message == "all branches are disabled and there is no else branch"
    ));
}
