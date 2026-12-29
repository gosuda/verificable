use crate::testing::{
    cases::{self, Cases, ReplayError, Status},
    schedule::{self, Model, Outcome},
    sim::{
        self as tokio, Event, Failure, Runtime, State, Step,
        time::{Duration, Instant, sleep, timeout},
    },
};

#[test]
fn a_join_waits_for_a_wake() {
    let mut model = Runtime::new(async {
        let child = tokio::spawn(async {
            tokio::task::yield_now().await;
            42
        });
        assert_eq!(child.await.unwrap(), 42);
        Ok(())
    });
    let run = schedule::run(&mut model, 0, 4);
    assert_eq!(run.outcome, Outcome::Complete);
    assert_eq!(run.trace.len(), 4);
    assert!(run.trace.iter().all(|d| d.runnable.len() == 1));
    assert_eq!(run.trace[0], run.trace[3]);
    assert_eq!(run.trace[1], run.trace[2]);
    assert_ne!(run.trace[0], run.trace[1]);
}

#[test]
fn a_deadline_tie_has_both_outcomes_and_replays() {
    fn start() -> Runtime {
        Runtime::new(async {
            let start = Instant::now();
            let delay = Duration::from_secs(1_000_000);
            let result = timeout(delay, sleep(delay)).await;
            assert_eq!(start.elapsed(), delay);
            result.map_err(|_| "timeout".into())
        })
    }
    let mut outcomes = vec![];
    let search = schedule::explore_with(start, |model, run| {
        assert_eq!(run.trace[1].runnable.len(), 2);
        assert!(
            run.trace[1]
                .runnable
                .iter()
                .all(|s| matches!(s, Step::Timer { .. }))
        );
        outcomes.push(run.outcome.clone());
        let mut fresh = start();
        assert_eq!(&schedule::replay(&mut fresh, &run.trace), run);
        assert_eq!(fresh.state(), model.state());
    });
    assert!(search.exhaustive());
    assert_eq!((search.paths, search.failures), (4, 1));
    assert!(outcomes.contains(&Outcome::Complete));
    assert!(outcomes.contains(&Outcome::Failed(Failure::Root("timeout".into()))));
}

#[test]
fn a_timeout_withdraws_the_losing_sleep() {
    let mut model = Runtime::new(async {
        let start = Instant::now();
        timeout(Duration::from_secs(2), sleep(Duration::from_secs(9)))
            .await
            .unwrap_err();
        sleep(Duration::from_secs(10)).await;
        assert_eq!(start.elapsed(), Duration::from_secs(12));
        Ok(())
    });
    let run = schedule::run(&mut model, 3, 5);
    assert_eq!(run.outcome, Outcome::Complete);
    assert_eq!(run.trace.len(), 5);
    assert!(run.trace.iter().all(|d| d.runnable.len() == 1));
}

#[test]
fn cancel_an_unpolled_or_a_sleeping_child() {
    let mut sleeping = false;
    let search = schedule::explore_with(
        || {
            Runtime::new(async {
                let child = tokio::spawn(async {
                    sleep(Duration::from_secs(60)).await;
                    panic!("aborted child continued");
                });
                tokio::task::yield_now().await;
                let abort = child.abort_handle();
                abort.abort();
                child.abort();
                assert!(!child.is_finished());
                let error = child.await.unwrap_err();
                assert_eq!(error.id(), abort.id());
                assert!(error.is_cancelled() && abort.is_finished());
                Ok(())
            })
        },
        |model, run| {
            sleeping |= run.trace.len() == 5;
            assert_eq!(model.state().now, Instant::default());
            assert_eq!(
                run.trace
                    .iter()
                    .filter(|d| matches!(d.chosen, Step::Cancel(_)))
                    .count(),
                1
            );
        },
    );
    assert!(search.exhaustive() && sleeping);
    assert_eq!((search.paths, search.failures), (2, 0));
}

#[test]
fn case_replay_checks_observations_deadlines_and_outcomes() {
    fn scenario(delay: u8, note: &'static str, fail: bool) -> Runtime {
        Runtime::new(async move {
            sleep(Duration::from_nanos(delay.into())).await;
            tokio::observe(note);
            if tokio::choose(2).await == 1 && fail {
                return Err("second".into());
            }
            Ok(())
        })
    }
    let start = |&delay: &u8| scenario(delay, "recorded", true);
    let report = Cases::fixed([17]).check("choice", start, Runtime::state);
    assert_eq!(
        (report.status, report.paths, report.failures),
        (Status::Failed, 2, 1)
    );
    type Record = cases::Failure<u8, Step, Failure, State>;
    let bad = report.first_failure.unwrap();
    assert!(
        bad.states()
            .iter()
            .any(|s| s.events.contains(&Event::Observed("recorded".into())))
    );
    let loaded = Record::decode(&bad.encode().unwrap()).unwrap();
    loaded
        .replay_for("choice", &17, start, Runtime::state)
        .unwrap();
    assert!(matches!(
        loaded.replay("choice", |&n| scenario(n, "changed", true), Runtime::state),
        Err(ReplayError::States)
    ));
    assert!(matches!(
        loaded.replay(
            "choice",
            |&n| scenario(n + 1, "recorded", true),
            Runtime::state
        ),
        Err(ReplayError::Schedule(schedule::Mismatch::RunnableChanged))
    ));
    assert!(matches!(
        loaded.replay(
            "choice",
            |&n| scenario(n, "recorded", false),
            Runtime::state
        ),
        Err(ReplayError::Outcome)
    ));
}

#[test]
fn a_deadlock_is_distinct_from_an_unfinished_runnable_task() {
    use cases::Interruption;
    let report = Cases::fixed([0]).check(
        "stuck",
        |_| Runtime::new(std::future::pending()),
        Runtime::state,
    );
    assert_eq!(
        (report.status, report.interruption),
        (Status::Interrupted, Some(Interruption::Blocked))
    );
    let config = cases::Config {
        limits: schedule::Limits {
            paths: 1,
            samples: 0,
            steps: 3,
        },
        ..Default::default()
    };
    let report = Cases::fixed([0]).with(config).check(
        "spinning",
        |_| {
            Runtime::new(async {
                loop {
                    tokio::task::yield_now().await;
                }
            })
        },
        Runtime::state,
    );
    assert_eq!(report.steps, 3);
    assert_eq!(
        (report.status, report.interruption),
        (Status::Interrupted, Some(Interruption::StepLimit))
    );
}

#[test]
fn panics_fail_even_in_detached_children_and_leave_the_next_run_clean() {
    let mut model = Runtime::new(async {
        drop(tokio::spawn(async { panic!("detached") }));
        std::future::pending().await
    });
    let run = schedule::run(&mut model, 1, 2);
    assert!(
        matches!(run.outcome, Outcome::Failed(Failure::Panic { message, .. }) if message == "detached")
    );
    assert_eq!(model.runnable(), None);
    assert_eq!(
        schedule::run(&mut model, 1, 2).outcome,
        Outcome::Failed(Failure::Reused)
    );
    let mut fresh = Runtime::new(async { Ok(()) });
    assert_eq!(schedule::run(&mut fresh, 1, 1).outcome, Outcome::Complete);
}

async fn poll_once<F: Future + Unpin>(future: &mut F) -> std::task::Poll<F::Output> {
    std::future::poll_fn(|cx| std::task::Poll::Ready(std::pin::Pin::new(&mut *future).poll(cx)))
        .await
}

#[test]
fn detaching_a_pending_join_withdraws_its_waker() {
    let mut model = Runtime::new(async {
        let mut child = tokio::spawn(async { 42 });
        assert!(poll_once(&mut child).await.is_pending());
        drop(child);
        std::future::pending().await
    });
    let run = schedule::run(&mut model, 0, 2);
    assert_eq!(run.outcome, Outcome::Blocked);
    assert_eq!(run.trace.len(), 2);
}

#[test]
fn an_abort_handle_cannot_cancel_another_path() {
    use std::{cell::RefCell, rc::Rc};
    let handle = Rc::new(RefCell::new(None));
    let slot = handle.clone();
    let mut source = Runtime::new(async move {
        let child = tokio::spawn(async {});
        slot.replace(Some(child.abort_handle()));
        child.await.unwrap();
        Ok(())
    });
    assert_eq!(schedule::run(&mut source, 0, 1).outcome, Outcome::StepLimit);
    let abort = handle.take().unwrap();
    let ready = source.runnable();
    let mut other = Runtime::new(async move {
        abort.abort();
        Ok(())
    });
    let outcome = schedule::run(&mut other, 0, 1).outcome;
    assert!(matches!(outcome, Outcome::Failed(Failure::Panic { .. })));
    assert_eq!(source.runnable(), ready);
}

#[test]
fn repeated_wakes_coalesce_but_replay_checks_each_one() {
    fn start(count: usize) -> Runtime {
        Runtime::new(async move {
            let mut first = true;
            std::future::poll_fn(|cx| {
                if !std::mem::take(&mut first) {
                    return std::task::Poll::Ready(());
                }
                for _ in 0..count {
                    cx.waker().wake_by_ref();
                }
                std::task::Poll::Pending
            })
            .await;
            Err("after a wake".into())
        })
    }
    let report = Cases::fixed([()]).check("wakes", |_| start(2), Runtime::state);
    let bad = report.first_failure.unwrap();
    assert_eq!(bad.trace().len(), 2);
    assert!(matches!(
        bad.replay("wakes", |_| start(1), Runtime::state),
        Err(ReplayError::States)
    ));
    bad.replay("wakes", |_| start(2), Runtime::state).unwrap();
}

#[test]
fn a_withdrawn_choice_still_binds_its_alternatives() {
    fn start(count: usize) -> Runtime {
        Runtime::new(async move {
            let mut choice = Box::pin(tokio::choose(count));
            assert!(poll_once(&mut choice).await.is_pending());
            drop(choice);
            Err("stopped".into())
        })
    }
    let report = Cases::fixed([()]).check("withdraw", |_| start(2), Runtime::state);
    let bad = report.first_failure.unwrap();
    assert_eq!(bad.trace().len(), 1);
    assert!(matches!(
        bad.replay("withdraw", |_| start(3), Runtime::state),
        Err(ReplayError::States)
    ));
}

#[test]
fn interrupted_and_completed_paths_release_children_and_isolate_wakers() {
    use std::{cell::RefCell, rc::Rc, task::Poll};

    let saved = Rc::new(RefCell::new(None));
    for interrupted in [true, false] {
        let live = Rc::new(());
        let held = live.clone();
        let slot = saved.clone();
        let mut model = Runtime::new(async move {
            drop(tokio::spawn(std::future::poll_fn(move |cx| {
                let _held = &held;
                slot.replace(Some(cx.waker().clone()));
                Poll::<()>::Pending
            })));
            if interrupted {
                std::future::pending::<()>().await;
            }
            Ok(())
        });
        let run = schedule::run(&mut model, 0, 2);
        if interrupted {
            assert_eq!(run.outcome, Outcome::Blocked);
            assert_eq!(Rc::strong_count(&live), 2);
        } else {
            assert_eq!(run.outcome, Outcome::Complete);
            assert_eq!(Rc::strong_count(&live), 1);
        }
        drop(model);
        assert_eq!(Rc::strong_count(&live), 1);
    }

    let stale = saved.take().unwrap();
    let mut fresh = Runtime::new(async move {
        let child = tokio::spawn(std::future::pending::<()>());
        // Give the new child its first poll before notifying the old one.
        sleep(Duration::from_nanos(1)).await;
        stale.wake();
        child.await.unwrap();
        Ok(())
    });
    assert_eq!(schedule::run(&mut fresh, 0, 4).outcome, Outcome::Blocked);
}

#[test]
fn resetting_a_timer_withdraws_the_old_deadline_and_time_never_reverses() {
    let mut model = Runtime::new(async {
        let start = Instant::now();
        let mut timer = sleep(Duration::from_secs(3));
        assert!(poll_once(&mut timer).await.is_pending());
        let delay = Duration::from_nanos(17);
        std::pin::Pin::new(&mut timer).reset(start + delay);
        assert_eq!(timer.deadline(), start + delay);
        (&mut timer).await;
        assert!(timer.is_elapsed());
        tokio::time::sleep_until(start).await;
        assert_eq!(start.elapsed(), delay);
        let value = tokio::time::timeout_at(start, std::future::ready(42)).await;
        assert_eq!(value.unwrap(), 42);
        // A stale three-second timer would consume a step before this one.
        sleep(Duration::from_secs(5)).await;
        assert_eq!(start.elapsed(), Duration::from_secs(5) + delay);
        Ok(())
    });
    let run = schedule::run(&mut model, 42, 7);
    assert_eq!(run.outcome, Outcome::Complete);
    assert_eq!(run.trace.len(), 7);
}

#[test]
fn generated_input_and_order_are_fresh_even_when_shrinking() {
    use std::{cell::Cell, rc::Rc};

    let start = |&input: &u8| {
        Runtime::new(async move {
            let value = Rc::new(Cell::new(0));
            let writer = value.clone();
            let child = tokio::spawn(async move { writer.set(input) });
            tokio::task::yield_now().await;
            let seen = value.get();
            child.await.unwrap();
            tokio::observe(format!("published {} read {seen}", value.get()));
            if seen != input {
                return Err("stale read".into());
            }
            Ok(())
        })
    };
    let check = || {
        Cases::any::<u8>()
            .seed(42)
            .check("publish", start, Runtime::state)
    };
    let report = check();
    assert_eq!(report, check());
    assert_eq!(
        (report.status, report.inputs, report.failures),
        (Status::Failed, 2, 1)
    );
    let original = report.first_failure.unwrap();
    let smaller = report.shrunk.unwrap();
    assert_eq!((*original.input(), *smaller.input()), (u8::MAX, 1));
    for record in [original, smaller] {
        assert_eq!(*record.kind(), Failure::Root("stale read".into()));
        record.replay("publish", start, Runtime::state).unwrap();
    }
}
