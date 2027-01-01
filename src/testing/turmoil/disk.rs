//! A simulated filesystem and ring registry for one host.
//!
//! Create a fresh [`Disk`] per host and per run, including replay. Enter it
//! explicitly even inside [`super::hosts`]. Use and drop shim handles only
//! on the disk that created them. Different hosts can reuse descriptor numbers.
//! The public ring shim has no safe way to push a submission queue entry.

use super::{fs, io_uring::host};
use std::{
    future::poll_fn,
    pin::Pin,
    sync::{Arc, Mutex},
    time::Duration,
};

/// Both shims use the same tick. Exclusive access keeps the filesystem
/// clock fixed while the thread-local ring context is active.
pub struct Disk {
    fs: fs::Fs,
    rings: Arc<Mutex<host::IoUringHostState>>,
    now: Duration,
}

impl Disk {
    /// Start with an empty filesystem and no I/O latency.
    pub fn new(seed: u64) -> Self {
        Self::with_config(seed, fs::FsConfig::default())
    }

    /// Configure the host's seeded filesystem. Delayed async I/O requires
    /// a Tokio timer. Use the default timing with [`crate::testing::sim`].
    pub fn with_config(seed: u64, config: fs::FsConfig) -> Self {
        Self {
            fs: fs::Fs::builder().seed(seed).config(config).build(),
            rings: Arc::default(),
            now: Duration::ZERO,
        }
    }

    /// Run a synchronous tick at `now` since the simulated Unix epoch.
    /// Returning a future does not enter the disk when it is polled.
    pub fn with<R>(&mut self, now: Duration, f: impl FnOnce() -> R) -> R {
        self.now = now;
        self.fs.set_now(now);
        self.enter(f)
    }

    fn enter<R>(&self, f: impl FnOnce() -> R) -> R {
        let _fs = self.fs.enter();
        let _rings = host::enter(&self.rings, host::EnterCtx { now: self.now });
        f()
    }

    /// Sample `now` before each poll and restore both contexts on return.
    /// Use `disk.scope(|| start.elapsed(), future).await` with a Tokio or
    /// sim instant. Spawned tasks do not inherit these contexts.
    /// The future drops on this disk at its last tick, even on cancellation.
    pub fn scope<F: Future>(
        &mut self,
        mut now: impl FnMut() -> Duration,
        future: F,
    ) -> impl Future<Output = F::Output> {
        let mut scoped = Scoped {
            disk: self,
            future: Some(Box::pin(future)),
        };
        poll_fn(move |cx| {
            let Scoped { disk, future } = &mut scoped;
            disk.with(now(), || future.as_mut().unwrap().as_mut().poll(cx))
        })
    }

    /// Crash the filesystem and invalidate this host's rings.
    /// The filesystem shim retains open handles, so drop files before a crash.
    /// To keep a new file, sync its contents and its parent directory.
    pub fn crash(&mut self) {
        self.fs.crash();
        self.rings.lock().expect("ring registry poisoned").crash();
    }
}

struct Scoped<'a, F> {
    disk: &'a mut Disk,
    future: Option<Pin<Box<F>>>,
}

impl<F> Drop for Scoped<'_, F> {
    fn drop(&mut self) {
        self.disk.enter(|| drop(self.future.take()));
    }
}
