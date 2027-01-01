#![cfg(feature = "tokio")]

use std::{io::ErrorKind, num::NonZeroUsize};
use verificable::testing::{
    cases::{Cases, Failure, ReplayError, Status},
    fault::{Action, Error, Plan},
    schedule::{self, Outcome},
    sim,
    storage::{Crash, Disk},
};

const BLOCKS: Crash = Crash::Blocks(NonZeroUsize::MIN);

fn ledger(capacity: usize, contents: &[u8]) -> Disk {
    let mut disk = Disk::new(capacity);
    disk.create("balances").unwrap();
    disk.write_at("balances", 0, contents).unwrap();
    disk.sync_file("balances").unwrap();
    disk.sync_dir();
    disk
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Bug {
    SplitFiles,
    Overwrite,
    UnsyncedRename,
    UnsyncedFile,
    FailedSync,
    OutOfSpace,
    BadRead,
}

async fn scenario(bug: Bug, fix: bool) -> Result<(), String> {
    use Bug::*;
    match bug {
        SplitFiles => {
            let mut disk = ledger(2, &[0]);
            disk.create("receipts").unwrap();
            disk.sync_dir();
            disk.write_at("balances", 0, &[100]).unwrap();
            if fix {
                disk.sync_file("balances").unwrap();
            }
            disk.write_at("receipts", 0, &[7]).unwrap();
            disk.sync_file("receipts").unwrap();
            let disk = disk.crash_with(BLOCKS).await;
            if disk.read("receipts").unwrap() == [7] && disk.read("balances").unwrap() != [100] {
                return Err("receipt covers an unpaid refund".into());
            }
        }
        Overwrite => {
            let mut disk = ledger(4, b"v12!");
            disk.write_at("balances", 1, b"34").unwrap();
            if fix {
                disk.sync_file("balances").unwrap();
            }
            let disk = disk.crash_with(BLOCKS).await;
            if !matches!(disk.read("balances").unwrap(), b"v12!" | b"v34!") {
                return Err("mixed generations".into());
            }
        }
        UnsyncedRename | UnsyncedFile => {
            let mut disk = ledger(6, b"old");
            disk.create("next").unwrap();
            disk.write_at("next", 0, b"new").unwrap();
            if fix || bug != UnsyncedFile {
                disk.sync_file("next").unwrap();
            }
            disk.rename("next", "balances").unwrap();
            if fix || bug != UnsyncedRename {
                disk.sync_dir();
            }
            let disk = disk.crash_with(Crash::LoseAll).await;
            assert_eq!(disk.read("next").unwrap_err().kind(), ErrorKind::NotFound);
            if disk.read("balances").unwrap() != b"new" {
                return Err("lost replacement".into());
            }
        }
        FailedSync => {
            let mut disk = ledger(1, &[0]);
            let mut faults = Plan::new()
                .on("sync", 1, Action::Fail)
                .sim_injector()
                .unwrap();
            disk.write_at("balances", 0, &[100]).unwrap();
            assert!(matches!(
                faults.call("sync", || disk.sync_file("balances")),
                Err(Error::Injected)
            ));
            if fix {
                faults.call("sync", || disk.sync_file("balances")).unwrap();
            }
            faults.finish().unwrap();
            let disk = disk.crash_with(BLOCKS).await;
            if disk.read("balances").unwrap() != [100] {
                return Err("acknowledged a failed sync".into());
            }
        }
        OutOfSpace => {
            let mut disk = ledger(2, &[7]);
            disk.create("other").unwrap();
            disk.write_at("other", 0, &[8]).unwrap();
            let write = disk.write_at("balances", 1, &[9]);
            let accepted = !fix || write.is_ok();
            assert_eq!(write.unwrap_err().kind(), ErrorKind::StorageFull);
            disk.sync_file("balances").unwrap();
            let disk = disk.crash_with(Crash::LoseAll).await;
            if accepted && disk.read("balances").unwrap() != [7, 9] {
                return Err("acknowledged an unwritten record".into());
            }
        }
        BadRead => {
            let disk = ledger(2, &[100, !100]);
            let mut record = disk.read_with_corruption("balances", 0).await.unwrap();
            if fix && record[0] != !record[1] {
                record = disk.read("balances").unwrap().to_vec();
            }
            assert_eq!(disk.read("balances").unwrap(), [100, !100]);
            if record[0] != 100 {
                return Err("wrong credit".into());
            }
        }
    }
    Ok(())
}

#[test]
fn each_disk_fault_exposes_a_bug_that_replays_and_has_a_passing_control() {
    use Bug::*;
    for (bug, paths, reason) in [
        (SplitFiles, 2, "receipt covers an unpaid refund"),
        (Overwrite, 3, "mixed generations"),
        (UnsyncedRename, 1, "lost replacement"),
        (UnsyncedFile, 1, "lost replacement"),
        (FailedSync, 2, "acknowledged a failed sync"),
        (OutOfSpace, 1, "acknowledged an unwritten record"),
        (BadRead, 2, "wrong credit"),
    ] {
        let start = |&fix: &bool| sim::Runtime::new(scenario(bug, fix));
        let name = format!("{bug:?}");
        let report = Cases::fixed([false]).check(&name, start, sim::Runtime::state);
        assert_eq!(
            (report.status, report.paths, report.failures),
            (Status::Failed, paths, 1),
            "{name}"
        );
        assert_eq!(report.samples, 0);
        let failure = report.first_failure.unwrap();
        assert_eq!(failure.kind(), &sim::Failure::Root(reason.into()));
        type Saved = Failure<bool, sim::Step, sim::Failure, sim::State>;
        Saved::decode(&failure.encode().unwrap())
            .unwrap()
            .replay_for(&name, &false, start, sim::Runtime::state)
            .unwrap();
        let control = Cases::fixed([true]).check(&name, start, sim::Runtime::state);
        assert_eq!(control.status, Status::Passed, "{name}");
    }
}

#[test]
fn changed_disk_contents_invalidate_replay_even_with_the_same_failure() {
    let start = |amount| {
        move |_: &()| {
            sim::Runtime::new(async move {
                let _ = ledger(1, &[amount]).crash_with(BLOCKS).await;
                Err("same failure".into())
            })
        }
    };
    let report = Cases::fixed([()]).check("disk", start(1), sim::Runtime::state);
    let failure = report.first_failure.unwrap();
    assert!(matches!(
        failure.replay("disk", start(2), sim::Runtime::state),
        Err(ReplayError::States)
    ));
}

#[test]
fn overlapping_writes_preserve_each_original_payload_and_old_bytes() {
    let start = || {
        sim::Runtime::new(async {
            let mut disk = ledger(5, b"abc");
            disk.write_at("balances", 1, b"XY").unwrap();
            disk.write_at("balances", 2, b"!").unwrap();
            disk.write_at("balances", 4, b"Z").unwrap();
            assert_eq!(disk.read("balances").unwrap(), b"aX!\0Z");
            let disk = disk.crash_with(BLOCKS).await;
            let bytes = disk.read("balances").unwrap().to_vec();
            assert_eq!(
                disk.crash_with(BLOCKS).await.read("balances").unwrap(),
                bytes
            );
            Err(String::from_utf8(bytes).unwrap())
        })
    };
    let mut recovered = Vec::new();
    let search = schedule::explore_with(start, |model, path| {
        let Outcome::Failed(sim::Failure::Root(image)) = &path.outcome else {
            panic!("unexpected outcome {:?}", path.outcome)
        };
        recovered.push(image.clone());
        let mut fresh = start();
        assert_eq!(schedule::replay(&mut fresh, &path.trace), *path);
        assert_eq!(fresh.state(), model.state());
    });
    assert!(search.exhaustive());
    // X! can arise from either X or XY followed by the later overwrite.
    assert_eq!(
        recovered,
        [
            "abc", "abc\0Z", "ab!", "ab!\0Z", "aXc", "aXc\0Z", "aX!", "aX!\0Z", "aXY", "aXY\0Z",
            "aX!", "aX!\0Z",
        ]
    );
}

#[test]
fn invalid_calls_are_atomic_and_do_not_add_choices() {
    let report = Cases::fixed([()]).check(
        "errors",
        |_| {
            sim::Runtime::new(async {
                let mut disk = ledger(3, b"abc");
                for name in ["", ".", "..", "a/b", "a\0b"] {
                    assert_eq!(
                        disk.create(name).unwrap_err().kind(),
                        ErrorKind::InvalidInput
                    );
                    assert_eq!(
                        disk.rename("balances", name).unwrap_err().kind(),
                        ErrorKind::InvalidInput
                    );
                }
                assert_eq!(
                    disk.create("balances").unwrap_err().kind(),
                    ErrorKind::AlreadyExists
                );
                assert_eq!(
                    disk.rename("missing", "balances").unwrap_err().kind(),
                    ErrorKind::NotFound
                );
                assert_eq!(
                    disk.sync_file("missing").unwrap_err().kind(),
                    ErrorKind::NotFound
                );
                assert_eq!(
                    disk.write_at("balances", usize::MAX, b"x")
                        .unwrap_err()
                        .kind(),
                    ErrorKind::InvalidInput
                );
                disk.write_at("balances", usize::MAX, b"").unwrap();
                assert_eq!(
                    disk.write_at("balances", 1, b"long").unwrap_err().kind(),
                    ErrorKind::StorageFull
                );
                assert_eq!(
                    disk.read_with_corruption("balances", 3)
                        .await
                        .unwrap_err()
                        .kind(),
                    ErrorKind::InvalidInput
                );
                assert_eq!(disk.read("balances").unwrap(), b"abc");
                assert_eq!(
                    disk.crash_with(BLOCKS).await.read("balances").unwrap(),
                    b"abc"
                );
                Ok(())
            })
        },
        sim::Runtime::state,
    );
    assert_eq!(
        (report.status, report.paths, report.steps),
        (Status::Passed, 1, 1)
    );
}

#[test]
fn the_replaced_file_uses_space_until_the_directory_sync() {
    let mut disk = ledger(4, b"abc");
    disk.create("new").unwrap();
    disk.write_at("new", 0, b"x").unwrap();
    disk.rename("new", "balances").unwrap();
    disk.write_at("balances", 0, b"y").unwrap();
    assert_eq!(
        disk.write_at("balances", 1, b"123").unwrap_err().kind(),
        ErrorKind::StorageFull
    );
    disk.sync_dir();
    disk.write_at("balances", 1, b"123").unwrap();
    assert_eq!(disk.read("balances").unwrap(), b"y123");
}

#[test]
fn file_sync_follows_a_rename_even_when_the_name_rolls_back() {
    let report = Cases::fixed([()]).check(
        "rename",
        |_| {
            sim::Runtime::new(async {
                let mut disk = ledger(3, b"old");
                disk.rename("balances", "next").unwrap();
                disk.write_at("next", 0, b"new").unwrap();
                let mut faults = Plan::new()
                    .on("sync", 1, Action::LoseResponse)
                    .sim_injector()
                    .unwrap();
                assert!(matches!(
                    faults.call("sync", || disk.sync_file("next")),
                    Err(Error::ResponseLost)
                ));
                faults.finish().unwrap();
                let disk = disk.crash_with(BLOCKS).await;
                assert_eq!(disk.read("balances").unwrap(), b"new");
                assert_eq!(disk.read("next").unwrap_err().kind(), ErrorKind::NotFound);
                Ok(())
            })
        },
        sim::Runtime::state,
    );
    assert_eq!((report.status, report.paths), (Status::Passed, 1));
}
