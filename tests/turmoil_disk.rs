#![cfg(all(unix, feature = "tokio"))]

use std::{
    future::{pending, poll_fn},
    io::{self, ErrorKind, Write},
    os::fd::AsRawFd,
    panic::{AssertUnwindSafe, catch_unwind},
    task::{Context, Waker},
    time::{Duration, UNIX_EPOCH},
};
use verificable::testing::{
    schedule::{self, Outcome},
    sim,
    turmoil::{
        disk::Disk,
        fs::{FsConfig, FsContext, shim::std::fs, shim::tokio::fs as async_fs},
        hosts,
        io_uring::{AsyncFd, IoUring},
    },
};

fn assert_unset() {
    let mut set = false;
    FsContext::current_if_set(|_| set = true);
    assert!(!set);
    // The ring shim exposes no optional lookup outside a host.
    assert!(catch_unwind(|| IoUring::new(1)).is_err());
}

#[test]
fn crash_keeps_synced_data_and_directory_entries_only() -> io::Result<()> {
    let mut disk = Disk::new(7);
    let ring = disk.with(Duration::ZERO, || {
        let mut file = fs::File::create("/log")?;
        file.write_all(b"saved")?;
        file.sync_all()?;
        fs::sync_dir("/")?;
        file.write_all(b" pending")?;
        assert_eq!(fs::read("/log")?, b"saved pending");

        fs::write("/orphan", b"data")?;
        fs::File::open("/orphan")?.sync_all()?;
        assert_eq!(fs::read("/orphan")?, b"data");
        IoUring::new(4)
    })?;
    disk.crash();
    disk.with(Duration::from_secs(1), || {
        assert_eq!(fs::read("/log")?, b"saved");
        assert_eq!(fs::read("/orphan").unwrap_err().kind(), ErrorKind::NotFound);
        assert_eq!(ring.submit().unwrap_err().kind(), ErrorKind::NotFound);
        let replacement = IoUring::new(4)?;
        drop(ring);
        assert_eq!(replacement.submit()?, 0);
        Ok(())
    })
}

#[test]
fn nested_hosts_restore_both_contexts_on_unwind() -> io::Result<()> {
    let mut outer = Disk::new(1);
    let mut inner = Disk::new(2);
    outer.with(Duration::from_secs(5), || {
        fs::write("/same", b"outer")?;
        let mut ring = IoUring::new(2)?;
        let result = catch_unwind(AssertUnwindSafe(|| {
            inner.with(Duration::from_secs(9), || {
                fs::write("/same", b"inner").unwrap();
                let mut other = IoUring::new(8).unwrap();
                assert_eq!(other.submission().capacity(), 8);
                panic!("end tick");
            });
        }));
        assert_eq!(
            result.unwrap_err().downcast_ref::<&str>(),
            Some(&"end tick")
        );
        assert_eq!(ring.submission().capacity(), 2);
        assert_eq!(fs::read("/same")?, b"outer");
        assert_eq!(FsContext::current(|ctx| ctx.now), Duration::from_secs(5));
        inner.crash();
        assert_eq!(ring.submit()?, 0);
        assert_eq!(fs::read("/same")?, b"outer");
        Ok::<_, io::Error>(())
    })?;
    assert_unset();
    Ok(())
}

#[test]
fn hosts_have_independent_repeatable_random_streams() {
    fn sample(disk: &mut Disk) -> [u8; 16] {
        disk.with(Duration::ZERO, || {
            FsContext::current(|mut ctx| std::array::from_fn(|_| ctx.random_u8()))
        })
    }
    let mut first = Disk::new(10);
    let mut replay = Disk::new(10);
    let bytes = sample(&mut first);
    assert_ne!(bytes, sample(&mut Disk::new(11)));
    assert_eq!(bytes, sample(&mut replay));
    assert_eq!(sample(&mut first), sample(&mut replay));
}

#[test]
fn turmoil_clients_enter_their_own_disks() -> hosts::Result {
    let mut world = hosts::Builder::new().rng_seed(7).epoch(UNIX_EPOCH).build();
    for (name, seed) in [("alpha", 1), ("beta", 2)] {
        world.client(name, async move {
            let mut disk = Disk::new(seed);
            disk.scope(hosts::elapsed, async {
                let ring = IoUring::new(2)?;
                async_fs::write("/name", name).await?;
                tokio::time::sleep(Duration::from_millis(5)).await;
                assert_eq!(async_fs::read_to_string("/name").await?, name);
                assert_eq!(FsContext::current(|ctx| ctx.now), hosts::elapsed());
                assert_eq!(ring.submit()?, 0);
                Ok(())
            })
            .await
        });
    }
    world.run()?;
    assert_unset();
    Ok(())
}

async fn round_trip(delay: impl Future<Output = ()>) -> io::Result<()> {
    let mut ring = IoUring::new(4)?;
    assert!(ring.submission().is_empty());
    async_fs::write("/data", b"first").await?;
    delay.await;
    assert_eq!(async_fs::read("/data").await?, b"first");
    async_fs::write("/data", b"next").await?;
    assert_eq!(ring.submit()?, 0);
    let mut completions = ring.completion();
    completions.sync();
    assert!(completions.next().is_none());
    Ok(())
}

#[tokio::test(start_paused = true)]
async fn tokio_reenters_after_file_latency() -> io::Result<()> {
    let mut config = FsConfig::default();
    let latency = Duration::from_millis(3);
    config
        .io_latency()
        .min_latency(latency)
        .max_latency(latency);
    let mut disk = Disk::with_config(12, config);
    let start = tokio::time::Instant::now();
    disk.scope(|| start.elapsed(), round_trip(tokio::task::yield_now()))
        .await?;
    assert!(start.elapsed() >= latency * 3);
    assert_unset();
    disk.with(start.elapsed(), || {
        assert_eq!(fs::read("/data")?, b"next");
        assert!(fs::metadata("/data")?.modified()? >= UNIX_EPOCH + latency * 2);
        Ok(())
    })
}

#[test]
fn sim_uses_virtual_time_and_replays_with_a_fresh_disk() {
    let run = || {
        sim::Runtime::new(async {
            let mut disk = Disk::new(12);
            let start = sim::time::Instant::now();
            let delay = Duration::from_nanos(42);
            disk.scope(|| start.elapsed(), round_trip(sim::time::sleep(delay)))
                .await
                .unwrap();
            disk.with(start.elapsed(), || {
                assert_eq!(fs::read("/data").unwrap(), b"next");
                assert_eq!(
                    fs::metadata("/data").unwrap().modified().unwrap(),
                    UNIX_EPOCH + delay
                );
            });
            Ok(())
        })
    };
    let path = schedule::run(&mut run(), 0, 8);
    assert_eq!(path.outcome, Outcome::Complete);
    assert_eq!(
        schedule::replay(&mut run(), &path.trace).outcome,
        Outcome::Complete
    );
    assert_unset();
}

#[test]
fn crashing_a_host_wakes_a_ring_waiter() {
    let mut runtime = sim::Runtime::new(async {
        let mut disk = Disk::new(3);
        let ring = disk.with(Duration::ZERO, || IoUring::new(4).unwrap());
        let fd = disk.with(Duration::ZERO, || AsyncFd::new(ring.as_raw_fd()).unwrap());
        let mut wait = Box::pin(fd.readable());
        let mut crashed = false;
        let result = poll_fn(|cx| {
            let ready = disk.with(Duration::ZERO, || wait.as_mut().poll(cx));
            if !crashed {
                assert!(ready.is_pending());
                disk.crash();
                crashed = true;
            }
            ready
        })
        .await;
        assert!(matches!(result, Err(e) if e.kind() == ErrorKind::NotFound));
        disk.with(Duration::ZERO, || drop(ring));
        Ok(())
    });
    // No timer or second runnable task can wake the waiter.
    assert_eq!(schedule::run(&mut runtime, 0, 2).outcome, Outcome::Complete);
    assert_unset();
}

#[test]
fn cancellation_drops_handles_on_their_own_host() {
    for poll_first in [false, true] {
        let mut disk = Disk::new(1);
        let (file, ring) = disk.with(Duration::ZERO, || {
            (fs::File::create("/open").unwrap(), IoUring::new(2).unwrap())
        });
        let fd = ring.as_raw_fd();
        let mut task = Box::pin(disk.scope(|| Duration::from_secs(7), async move {
            let _handles = (file, ring);
            pending::<()>().await;
        }));
        if poll_first {
            let mut cx = Context::from_waker(Waker::noop());
            assert!(task.as_mut().poll(&mut cx).is_pending());
        }
        assert_unset();
        Disk::new(2).with(Duration::ZERO, || {
            let file = fs::File::create("/other").unwrap();
            let ring = IoUring::new(8).unwrap();
            drop(task);
            assert_eq!(ring.submit().unwrap(), 0);
            assert!(file.metadata().is_ok());
        });
        disk.with(Duration::from_secs(8), || {
            assert!(FsContext::current(|ctx| ctx.fs.open_handles.is_empty()));
            assert!(matches!(AsyncFd::new(fd), Err(e) if e.kind() == ErrorKind::NotFound));
        });
        assert_unset();
    }
}
