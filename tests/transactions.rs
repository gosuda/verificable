#![cfg(feature = "tokio")]

use std::{cell::RefCell, collections::BTreeSet, rc::Rc};
use verificable::testing::{
    cases::{Cases, ReplayError, Status},
    history::Verdict,
    sim,
    transaction::{Commit, CommitAction, Isolation, SnapshotError, Store},
};

fn check_both_levels<F>(name: &str, scenario: impl Fn(Isolation) -> F)
where
    F: Future<Output = Result<(), String>> + 'static,
{
    let cases = Cases::fixed([Isolation::Serializable, Isolation::Snapshot]);
    let report = cases.check(
        name,
        |&level| sim::Runtime::new(scenario(level)),
        sim::Runtime::state,
    );
    assert_eq!(
        (report.status, report.paths),
        (Status::Passed, 2),
        "{report:?}"
    );
}

#[test]
fn repeatable_reads_staged_writes_and_rollback_are_private() {
    check_both_levels("rollback", |level| async move {
        let store = Store::new(level, [('x', 1)]);
        assert_eq!(store.check_snapshot(), Err(SnapshotError::Empty));
        assert_eq!(store.check_serializable(0).verdict, Verdict::Empty);
        let mut first = store.begin();
        let mut second = store.clone().begin();
        assert_eq!((first.id(), second.id()), (0, 1));
        first.write('x', 2);
        first.write('y', 3);
        assert_eq!(first.read(&'y'), Some(3));
        first.write('x', 4);
        assert_eq!(first.read(&'x'), Some(4));
        assert_eq!(second.read(&'x'), Some(1));
        assert_eq!(store.version(&'x'), Some(0));
        assert_eq!(store.version(&'y'), None);
        assert_eq!(first.commit().await, Commit::Committed);
        assert_eq!(store.version(&'x'), Some(1));
        assert_eq!(store.version(&'y'), Some(1));
        assert_eq!(second.read(&'x'), Some(1));
        assert_eq!(second.read(&'y'), None);
        second.write('z', 5);
        second.rollback();
        let mut third = store.begin();
        assert_eq!(third.read(&'z'), None);
        assert_eq!(third.read(&'x'), Some(4));
        assert_eq!(third.read(&'y'), Some(3));
        assert_eq!(third.commit().await, Commit::Committed);
        assert_eq!(store.snapshot(), [('x', 4), ('y', 3)].into());
        assert_eq!(store.version(&'x'), Some(1));
        assert_eq!(store.check_snapshot(), Ok(()));
        assert_eq!(
            store.check_serializable(10).verdict,
            Verdict::Witness(vec![1, 0, 2])
        );
        Ok(())
    });
}

#[test]
fn a_concurrent_blind_write_of_the_same_value_conflicts_at_both_levels() {
    check_both_levels("blind", |level| async move {
        let store = Store::new(level, [('x', 1)]);
        let mut older = store.begin();
        older.write('x', 2);
        older.write('y', 3);
        let mut writer = store.begin();
        writer.write('x', 1);
        assert_eq!(writer.commit().await, Commit::Committed);
        assert_eq!(older.commit().await, Commit::Rejected);
        assert_eq!(store.snapshot(), [('x', 1)].into());
        assert_eq!(store.version(&'x'), Some(1));
        assert_eq!(store.check_snapshot(), Ok(()));
        assert!(matches!(
            store.check_serializable(2).verdict,
            Verdict::Witness(_)
        ));
        Ok(())
    });
}

#[test]
fn either_writer_can_win_and_the_loser_publishes_nothing() {
    for level in [Isolation::Snapshot, Isolation::Serializable] {
        let winners = Rc::new(RefCell::new(BTreeSet::new()));
        let start = |_: &()| {
            let winners = winners.clone();
            sim::Runtime::new(async move {
                let store = Store::new(level, []);
                // Both begin before the scheduler can choose either commit.
                let [a, b] = [1, 2].map(|writer| {
                    let mut tx = store.begin();
                    tx.write(0, writer);
                    tx.write(writer, 70);
                    sim::spawn(tx.commit())
                });
                let winner = match (a.await.unwrap(), b.await.unwrap()) {
                    (Commit::Committed, Commit::Rejected) => 1,
                    (Commit::Rejected, Commit::Committed) => 2,
                    other => return Err(format!("unexpected replies {other:?}")),
                };
                assert_eq!(store.snapshot(), [(0, winner), (winner, 70)].into());
                assert_eq!(store.check_snapshot(), Ok(()));
                winners.borrow_mut().insert(winner);
                Ok(())
            })
        };
        let report = Cases::fixed([()]).check("competing-writes", start, sim::Runtime::state);
        assert_eq!(report.status, Status::Passed, "{report:?}");
        assert_eq!(*winners.borrow(), [1, 2].into());
    }
}

#[test]
fn reading_a_missing_key_tracks_a_later_insert() {
    check_both_levels("insert", |level| async move {
        let store = Store::new(level, []);
        let mut reader = store.begin();
        assert_eq!(reader.read(&'x'), None);
        reader.write('y', 3);
        let mut writer = store.begin();
        writer.write('x', 1);
        assert_eq!(writer.commit().await, Commit::Committed);
        let result = reader.commit().await;
        match level {
            Isolation::Serializable => {
                assert_eq!(result, Commit::Rejected);
                assert_eq!(store.snapshot(), [('x', 1)].into());
            }
            Isolation::Snapshot => {
                assert_eq!(result, Commit::Committed);
                assert_eq!(store.snapshot(), [('x', 1), ('y', 3)].into());
            }
        }
        assert_eq!(store.check_snapshot(), Ok(()));
        Ok(())
    });
}

#[test]
fn dropping_an_unfinished_transaction_leaves_no_writes_or_assumed_outcome() {
    let start = |_: &()| {
        sim::Runtime::new(async {
            let store = Store::new(Isolation::Snapshot, []);
            let mut abandoned = store.begin();
            abandoned.write(5, 9);
            drop(abandoned);
            store.begin().rollback();
            assert!(store.snapshot().is_empty());
            assert_eq!(store.check_snapshot(), Err(SnapshotError::Pending(vec![0])));
            let result = store.check_serializable(1);
            assert_eq!(result.verdict, Verdict::Pending(vec![0]));
            assert_eq!(result.attempts, 0);
            Ok(())
        })
    };
    let report = Cases::fixed([()]).check("pending", start, sim::Runtime::state);
    assert_eq!(report.status, Status::Passed, "{report:?}");
}

#[test]
fn cancelling_a_registered_commit_withdraws_its_choice_and_leaves_it_pending() {
    let start = |_: &()| {
        sim::Runtime::new(async {
            let store = Store::new(Isolation::Serializable, []);
            let mut tx = store.begin();
            tx.write(1, 70);
            // Poll the commit once, then cancel it before its choice runs.
            sim::select! {
                biased;
                _ = tx.commit() => return Err("commit did not suspend".into()),
                _ = std::future::ready(()) => {}
            }
            assert!(store.snapshot().is_empty());
            assert_eq!(store.check_snapshot(), Err(SnapshotError::Pending(vec![0])));
            assert_eq!(
                store.check_serializable(0).verdict,
                Verdict::Pending(vec![0])
            );
            Ok(())
        })
    };
    let report = Cases::fixed([()]).check("cancel", start, sim::Runtime::state);
    assert_eq!(
        (report.status, report.paths),
        (Status::Passed, 1),
        "{report:?}"
    );
}

#[test]
fn a_lost_successful_reply_does_not_mask_a_real_conflict() {
    check_both_levels("conflict", |level| async move {
        let store = Store::new(level, []);
        let mut first = store.begin();
        let mut second = store.begin();
        first.write('x', 1);
        second.write('x', 2);
        second.write('y', 3);
        let lost = &[CommitAction::LoseResponse];
        assert_eq!(first.commit_with(lost).await, Commit::Unknown);
        assert_eq!(second.commit_with(lost).await, Commit::Rejected);
        assert_eq!(store.snapshot(), [('x', 1)].into());
        assert_eq!(store.check_snapshot(), Ok(()));
        Ok(())
    });
}

#[test]
fn commit_choices_are_scheduled_and_both_disconnects_look_identical() {
    use CommitAction::*;
    let results = Rc::new(RefCell::new(Vec::new()));
    let start = |_: &()| {
        let results = results.clone();
        sim::Runtime::new(async move {
            let store = Store::new(Isolation::Serializable, []);
            let mut tx = store.begin();
            tx.write(4, 70);
            let reply = tx
                .commit_with(&[Apply, Reject, LoseResponse, Disconnect])
                .await;
            results.borrow_mut().push((reply, store.version(&4)));
            assert_eq!(store.check_snapshot(), Ok(()));
            assert_eq!(
                store.check_serializable(1).verdict,
                Verdict::Witness(vec![0])
            );
            Ok(())
        })
    };
    let report = Cases::fixed([()]).check("outcomes", start, sim::Runtime::state);
    assert_eq!(
        (report.status, report.paths),
        (Status::Passed, 4),
        "{report:?}"
    );
    assert_eq!(
        *results.borrow(),
        [
            (Commit::Committed, Some(1)),
            (Commit::Rejected, None),
            (Commit::Unknown, Some(1)),
            (Commit::Unknown, None)
        ]
    );
}

#[test]
fn a_changed_private_write_or_loss_point_breaks_replay_even_for_the_same_failure() {
    let start = |value, action| {
        move |_: &()| {
            sim::Runtime::new(async move {
                let store = Store::new(Isolation::Serializable, []);
                let mut tx = store.begin();
                tx.write('x', value);
                assert_eq!(tx.commit_with(&[action]).await, Commit::Unknown);
                Err("unknown".into())
            })
        }
    };
    let original = start(7, CommitAction::Disconnect);
    let report = Cases::fixed([()]).check("lost", original, sim::Runtime::state);
    let failure = report.first_failure.unwrap();
    assert_eq!(failure.kind(), &sim::Failure::Root("unknown".into()));
    failure
        .replay("lost", original, sim::Runtime::state)
        .unwrap();
    for changed in [
        start(8, CommitAction::Disconnect),
        start(7, CommitAction::LoseResponse),
    ] {
        assert!(matches!(
            failure.replay("lost", changed, sim::Runtime::state),
            Err(ReplayError::States)
        ));
    }
}
