#![cfg(feature = "tokio")]

use std::{future::pending, num::NonZeroUsize};
use verificable::testing::{
    cases::{Cases, Failure, ReplayError, Status},
    schedule::{self, Outcome},
    sim::{
        self,
        restart::{Node, Process},
        sync::{mpsc, oneshot},
        time::{Duration, Instant, sleep},
    },
    storage::{Crash, Disk},
};

const LATE: Duration = Duration::from_secs(100);

struct Refund {
    id: u8,
    committed: Option<oneshot::Sender<()>>,
    reply: oneshot::Sender<u8>,
}

async fn serve(process: Process, mut inbox: mpsc::UnboundedReceiver<Refund>, dedup: bool) {
    let mut handled = 0;
    while let Some(request) = inbox.recv().await {
        handled += 1;
        assert_eq!(handled, 1, "each boot should see just one request");
        let total = process.with_disk(|disk| {
            let record = disk.read("refund").unwrap();
            let mut paid = record[1];
            if !dedup || record[0] != request.id {
                paid += 100;
                disk.write_at("refund", 0, &[request.id, paid]).unwrap();
                disk.sync_file("refund").unwrap();
            }
            paid
        });
        sim::observe(format!("committed {} {total}", request.id));
        if let Some(signal) = request.committed {
            signal.send(()).unwrap();
            sleep(LATE).await;
        }
        request.reply.send(total).unwrap();
    }
}

async fn retry(dedup: bool) -> Result<(), String> {
    let server = move |process, inbox| serve(process, inbox, dedup);
    let mut disk = Disk::new(2);
    disk.create("refund").unwrap();
    disk.write_at("refund", 0, &[0, 0]).unwrap();
    disk.sync_file("refund").unwrap();
    disk.sync_dir();

    let (first, old) = Node::restart(disk, server);
    let (signal, committed) = oneshot::channel();
    let (reply, waiting) = oneshot::channel();
    old.send(Refund {
        id: 7,
        committed: Some(signal),
        reply,
    })
    .unwrap();
    committed.await.unwrap();
    let (reply, queued) = oneshot::channel();
    old.send(Refund {
        id: 8,
        committed: None,
        reply,
    })
    .unwrap();

    // The sender of the first reply is in the interrupted server, the
    // second still in its mailbox. Both disappear. The peer stays alive.
    let peer = sim::spawn(async move {
        assert!(waiting.await.is_err());
        assert!(queued.await.is_err());
    });
    let disk = first.crash(Crash::LoseAll).await;
    assert_eq!(disk.read("refund").unwrap(), [7, 100]);
    assert!(old.is_closed());
    peer.await.unwrap();

    let (second, fresh) = Node::restart(disk, server);
    let (reply, response) = oneshot::channel();
    fresh
        .send(Refund {
            id: 7,
            committed: None,
            reply,
        })
        .unwrap();
    let total = response.await.unwrap();
    let disk = second.crash(Crash::LoseAll).await;
    assert_eq!(Instant::now(), Instant::default());
    if total != 100 || disk.read("refund").unwrap() != [7, 100] {
        return Err(format!("retry paid {total}"));
    }
    Ok(())
}

#[test]
fn a_peer_retries_the_same_id_after_commit_before_reply() {
    let run = |&dedup: &bool| sim::Runtime::new(retry(dedup));
    let fixed = Cases::fixed([true]).check("commit", run, sim::Runtime::state);
    assert_eq!(fixed.status, Status::Passed);
    let broken = Cases::fixed([false]).check("commit", run, sim::Runtime::state);
    assert_eq!(broken.status, Status::Failed);
    assert_eq!(broken.failures, fixed.paths);
    assert_eq!(broken.samples, 0);
    let failure = broken.first_failure.unwrap();
    assert_eq!(failure.kind(), &sim::Failure::Root("retry paid 200".into()));
    type Saved = Failure<bool, sim::Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&failure.encode().unwrap()).unwrap();
    saved.replay("commit", run, sim::Runtime::state).unwrap();
    assert!(matches!(
        saved.replay("commit", |_| run(&true), sim::Runtime::state),
        Err(ReplayError::Outcome)
    ));
}

#[test]
fn a_crash_cancels_descendants_and_timers_but_preserves_sent_replies() {
    let search = schedule::explore_with(
        || {
            sim::Runtime::new(async {
                let (reply, received) = oneshot::channel();
                let (ready, registered) = oneshot::channel();
                let (node, _sender) = Node::restart(
                    Disk::new(0),
                    move |process, _: mpsc::UnboundedReceiver<()>| async move {
                        let child = process.clone();
                        process.spawn(async move {
                            child.spawn(async move {
                                reply.send(42).unwrap();
                                ready.send(()).unwrap();
                                sleep(LATE).await;
                                panic!("grandchild ran after crash");
                            });
                            sleep(LATE).await;
                            panic!("child ran after crash");
                        });
                        sleep(LATE).await;
                        panic!("server ran after crash");
                    },
                );
                registered.await.unwrap();
                let start = Instant::now();
                let peer = sim::spawn(sleep(Duration::from_secs(1)));
                let _disk = node.crash(Crash::LoseAll).await;
                assert_eq!(received.await.unwrap(), 42);
                peer.await.unwrap();
                assert_eq!(start.elapsed(), Duration::from_secs(1));
                // A timer left behind by the old boot would fire before this one.
                sleep(LATE).await;
                Ok(())
            })
        },
        |_, run| {
            assert_eq!(run.outcome, Outcome::Complete);
            let mut cancelled = 0;
            let mut timers = Vec::new();
            for step in &run.trace {
                match step.chosen {
                    sim::Step::Cancel(_) => cancelled += 1,
                    sim::Step::Timer { deadline, .. } => timers.push(deadline),
                    _ => {}
                }
            }
            let first = Instant::default() + Duration::from_secs(1);
            assert_eq!(timers, [first, first + LATE]);
            assert_eq!(cancelled, 3);
        },
    );
    assert!(search.exhaustive() && search.paths > 1);
}

#[test]
fn only_surviving_bytes_reach_a_fresh_boot() {
    let start = || {
        sim::Runtime::new(async {
            let (ready, staged) = oneshot::channel();
            let (node, _old) = Node::restart(
                Disk::new(2),
                move |process, _: mpsc::UnboundedReceiver<()>| async move {
                    process.with_disk(|disk| {
                        disk.create("data").unwrap();
                        disk.sync_dir();
                        disk.write_at("data", 0, b"AB").unwrap();
                    });
                    ready.send(()).unwrap();
                    pending::<()>().await;
                },
            );
            staged.await.unwrap();
            let disk = node.crash(Crash::Blocks(NonZeroUsize::MIN)).await;
            let expected = disk.read("data").unwrap().to_vec();
            let (tx, rx) = oneshot::channel();
            let (fresh, _new) = Node::restart(
                disk,
                move |process, _: mpsc::UnboundedReceiver<()>| async move {
                    tx.send(process.with_disk(|d| d.read("data").unwrap().to_vec()))
                        .unwrap();
                },
            );
            assert_eq!(rx.await.unwrap(), expected);
            let disk = fresh.crash(Crash::LoseAll).await;
            assert_eq!(disk.read("data").unwrap(), expected);
            Err(String::from_utf8(expected).unwrap())
        })
    };
    let mut images = vec![];
    let search = schedule::explore_with(start, |model, run| {
        let Outcome::Failed(sim::Failure::Root(bytes)) = &run.outcome else {
            panic!("unexpected outcome {:?}", run.outcome)
        };
        images.push(bytes.clone());
        let mut replay = start();
        assert_eq!(schedule::replay(&mut replay, &run.trace), *run);
        assert_eq!(model.state(), replay.state());
    });
    assert!(search.exhaustive());
    assert_eq!(images, ["", "A", "AB"]);
}

#[test]
fn a_read_takes_a_snapshot_without_holding_the_node_disk_across_await() {
    let report = Cases::fixed([()]).check(
        "snapshot",
        |_| {
            sim::Runtime::new(async {
                let (tx, rx) = oneshot::channel();
                let (node, _mail) = Node::restart(
                    Disk::new(1),
                    move |process, _: mpsc::UnboundedReceiver<()>| async move {
                        let read = process.with_disk(|disk| {
                            disk.create("data").unwrap();
                            disk.write_at("data", 0, &[2]).unwrap();
                            disk.read_with_corruption("data", 0)
                        });
                        process.with_disk(|d| d.write_at("data", 0, &[4]).unwrap());
                        tx.send(read.await.unwrap()).unwrap();
                    },
                );
                assert!(matches!(rx.await.unwrap().as_slice(), [2] | [3]));
                let disk = node.crash(Crash::LoseAll).await;
                assert!(disk.read("data").is_err());
                Ok(())
            })
        },
        sim::Runtime::state,
    );
    assert_eq!((report.status, report.paths), (Status::Passed, 2));
}

#[test]
fn a_process_from_an_old_boot_cannot_access_the_restarted_disk() {
    let start = |_: &()| {
        sim::Runtime::new(async {
            let (tx, rx) = oneshot::channel();
            let (first, _mail) = Node::restart(
                Disk::new(1),
                move |process, _: mpsc::UnboundedReceiver<()>| async move {
                    assert!(tx.send(process).is_ok());
                },
            );
            let stale = rx.await.unwrap();
            let disk = first.crash(Crash::LoseAll).await;
            let (_second, _mail) =
                Node::restart(disk, move |_, _: mpsc::UnboundedReceiver<()>| async move {
                    stale.with_disk(|d| d.create("invalid").unwrap());
                });
            pending::<()>().await;
            Ok(())
        })
    };
    let report = Cases::fixed([()]).check("old boot", start, sim::Runtime::state);
    let failure = report.first_failure.unwrap();
    assert!(matches!(failure.kind(),
        sim::Failure::Panic { message, .. } if message == "process used outside its boot"));
    failure
        .replay("old boot", start, sim::Runtime::state)
        .unwrap();
}

#[test]
fn crashing_before_the_first_poll_also_closes_the_mailbox() {
    let report = Cases::fixed([()]).check(
        "unpolled",
        |_| {
            sim::Runtime::new(async {
                let (node, mail) =
                    Node::restart(Disk::new(0), |_, _: mpsc::UnboundedReceiver<()>| async {
                        panic!("cancelled boot ran");
                    });
                mail.send(()).unwrap();
                let _disk = node.crash(Crash::LoseAll).await;
                assert!(mail.send(()).is_err());
                Ok(())
            })
        },
        sim::Runtime::state,
    );
    assert_eq!((report.status, report.paths), (Status::Passed, 1));
}
