include!("../../examples/refund_history.rs");

use std::future::pending;
use verificable::testing::cases::{Interruption, ReplayError};

#[test]
fn both_refund_implementations_run_and_the_split_failure_replays() {
    main().unwrap();
    let split = |&input: &Input| sim::Runtime::new(scenario(input, Update::Split));
    let report = requests().check("split-v1", split, sim::Runtime::state);
    assert_eq!((report.paths, report.samples, report.failures), (10, 0, 6));
    let failure = report.first_failure.unwrap();
    assert_eq!(failure.trace().len(), 7);
    let log: Vec<_> = failure
        .states()
        .iter()
        .flat_map(|s| &s.events)
        .filter_map(|e| match e {
            sim::Event::Observed(s) => Some(s.as_str()),
            _ => None,
        })
        .collect();
    assert_eq!(
        log,
        [
            "history 0 Invoke { id: 1, input: 7000 }",
            "history 1 Invoke { id: 2, input: 7000 }",
            "history 2 Respond { id: 1, response: true }",
            "history 3 Respond { id: 2, response: true }",
            "balance 10000 -> 3000",
        ]
    );
    let atomic = |&input: &Input| sim::Runtime::new(scenario(input, Update::Atomic));
    assert!(matches!(
        failure.replay("split-v1", atomic, sim::Runtime::state),
        Err(ReplayError::Outcome)
    ));
}

#[test]
fn changed_events_invalidate_replay_even_with_the_same_failure() {
    fn start(id: u64, input: u8, response: u8) -> sim::Runtime {
        sim::Runtime::new(async move {
            let mut history = History::simulated();
            history.invoke(id, input);
            sim::task::yield_now().await;
            history.respond(id, response);
            let result = history.check((), (), 1, |_, &x| Ok(x));
            assert!(matches!(result.verdict, Verdict::Violation(_)));
            Err("wrong echo".into())
        })
    }
    let original = |_: &()| start(1, 2, 3);
    let report = Cases::fixed([()]).check("echo", original, sim::Runtime::state);
    let failure = report.first_failure.unwrap();
    assert_eq!(failure.kind(), &sim::Failure::Root("wrong echo".into()));
    failure
        .replay("echo", original, sim::Runtime::state)
        .unwrap();
    for (id, input, response) in [(4, 2, 3), (1, 4, 3), (1, 2, 4)] {
        let changed = |_: &()| start(id, input, response);
        assert!(matches!(
            failure.replay("echo", changed, sim::Runtime::state),
            Err(ReplayError::States)
        ));
    }
}

#[test]
fn cancelling_two_calls_leaves_both_pending() {
    let start = |_: &()| {
        sim::Runtime::new(async {
            let history = Rc::new(RefCell::new(History::simulated()));
            let (send, mut recv) = sim::sync::mpsc::channel(2);
            let tasks = [1, 2].map(|id| {
                let history = history.clone();
                let send = send.clone();
                sim::spawn(async move {
                    history.borrow_mut().invoke(id, 7_000);
                    send.try_send(()).unwrap();
                    pending::<()>().await;
                    history.borrow_mut().respond(id, true);
                })
            });
            recv.recv().await.unwrap();
            recv.recv().await.unwrap();
            for task in &tasks {
                task.abort();
            }
            for task in tasks {
                assert!(task.await.unwrap_err().is_cancelled());
            }
            let report = history.borrow().check(10_000, 10_000, 4, super::model);
            assert_eq!(report.verdict, Verdict::Pending(vec![1, 2]));
            assert_eq!(report.attempts, 0);
            Ok(())
        })
    };
    let result = Cases::fixed([()]).check("cancel", start, sim::Runtime::state);
    assert_eq!(result.status, Status::Passed);
    assert!(result.paths > 1);
}

#[test]
fn a_later_blocked_call_does_not_erase_a_replayable_failure() {
    let start = |_: &()| {
        sim::Runtime::new(async {
            let mut history = History::simulated();
            history.invoke(1, 7_000);
            sim::select! {
                _ = async {} => history.respond(1, false),
                _ = async {} => pending().await,
            }
            let report = history.check(10_000, 10_000, 1, super::model);
            assert!(matches!(report.verdict, Verdict::Violation(_)));
            Err("wrong rejection".into())
        })
    };
    let result = Cases::fixed([()]).check("blocked", start, sim::Runtime::state);
    assert_eq!((result.status, result.failures), (Status::Failed, 1));
    assert_eq!(result.interruption, Some(Interruption::Blocked));
    let failure = result.first_failure.unwrap();
    assert_eq!(
        failure.kind(),
        &sim::Failure::Root("wrong rejection".into())
    );
    failure
        .replay("blocked", start, sim::Runtime::state)
        .unwrap();
}
