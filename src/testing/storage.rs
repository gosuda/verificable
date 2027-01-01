//! In-memory storage for deterministic crash tests.
//!
//! A single writer stages bytes in order. A successful sync commits all
//! pending writes, even if the caller never receives the reply. By default,
//! [a crash](Log::crash) loses the entire pending suffix.
//!
//! With the `tokio` feature, `Log::crash_with(Crash::Blocks(size))` lets
//! the cooperative `sim` scheduler choose a surviving prefix per write.
//! A later write can survive alone. Use `Disk` for offsets and directory
//! changes and `sim::restart::Node` to stop tasks with their disk.
//! There is no background flushing, sector tearing within a block, OS I/O
//! or atomicity with an external service. A passing test describes only the
//! selected model, inputs and schedules, never a particular device.
//!
//! Put the [fault plan](super::fault::Plan) in the case input. Use a fresh
//! log and injector on every path. Keep the injector across restarts so a
//! scheduled fault fires on the intended call. Choose when to crash explicitly.
//!
//! ```
//! use verificable::testing::{fault::{Action, Plan}, storage::Log};
//!
//! let plan = Plan::new().on("record", 1, Action::PartialWrite(2));
//! let mut faults = plan.injector()?;
//! let mut log = Log::restart(b"old");
//! assert_eq!(log.append(&mut faults, "record", b"new")?, 2);
//! assert_eq!(log.pending(), b"ne");
//! let mut log = Log::restart(log.crash()); // before sync
//! assert_eq!(log.durable(), b"old");
//! assert_eq!(log.append(&mut faults, "record", b"new")?, 3);
//! log.sync(&mut faults, "commit")?;
//! let log = Log::restart(log.crash()); // after sync
//! assert_eq!(log.durable(), b"oldnew");
//! faults.finish()?;
//! # Ok::<(), Box<dyn std::error::Error>>(())
//! ```
//!
//! With the `tokio` feature, `Plan::sim_injector` records the plan and
//! calls. `crash_with` records the selected prefixes and surviving bytes.
//! Use `sim::observe` for other application state. See
//! `examples/refund_recovery.rs` and `examples/storage_crash.rs`.

#[cfg(feature = "tokio")]
mod crash;
#[cfg(feature = "tokio")]
mod disk;
#[cfg(feature = "tokio")]
pub use crash::Crash;
#[cfg(feature = "tokio")]
pub use disk::Disk;

use super::fault::{Error, Injector};
use std::{fmt, io};

/// A fresh log is empty. Use [`Self::restart`] for a known initial image.
#[derive(Default)]
pub struct Log {
    durable: Vec<u8>,
    pending: Vec<u8>,
    #[cfg(feature = "tokio")]
    lengths: Vec<usize>,
}

// Existing sim recordings include this exact representation.
impl fmt::Debug for Log {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Log")
            .field("durable", &self.durable)
            .field("pending", &self.pending)
            .finish()
    }
}

impl Log {
    /// Open exactly the supplied durable bytes, with no pending writes.
    pub fn restart(durable: impl Into<Vec<u8>>) -> Self {
        Self {
            durable: durable.into(),
            ..Self::default()
        }
    }

    /// Bytes guaranteed to survive a crash now.
    pub fn durable(&self) -> &[u8] {
        &self.durable
    }

    /// Unsynced suffix, excluding any durable bytes.
    pub fn pending(&self) -> &[u8] {
        &self.pending
    }

    /// Stage one [named write](Injector::write). A partial write appends
    /// exactly the returned prefix. Check its length before committing.
    pub fn append(
        &mut self,
        faults: &mut Injector,
        point: &str,
        bytes: &[u8],
    ) -> Result<usize, Error<io::Error>> {
        let written = faults.write(point, &mut self.pending, bytes)?;
        #[cfg(feature = "tokio")]
        if written != 0 {
            self.lengths.push(written);
        }
        Ok(written)
    }

    /// Commit the entire pending suffix, including any incomplete records.
    /// [`Error::Injected`] leaves both buffers unchanged for a retry.
    /// [`Error::ResponseLost`] commits the bytes but loses the reply.
    pub fn sync(&mut self, faults: &mut Injector, point: &str) -> Result<(), Error<io::Error>> {
        faults.call(point, || {
            self.durable.append(&mut self.pending);
            #[cfg(feature = "tokio")]
            self.lengths.clear();
            Ok(())
        })
    }

    /// Stop this writer. Only the durable image survives for [`Self::restart`].
    #[must_use]
    pub fn crash(self) -> Vec<u8> {
        self.durable
    }
}
