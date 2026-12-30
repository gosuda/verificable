//! An in-memory, append-only log for deterministic crash tests.
//!
//! A single writer stages bytes in order. Only a successful sync moves them
//! to durable storage, all at once. A crash before sync loses the entire
//! pending suffix. A crash after sync keeps the new bytes, even if the
//! caller never received the reply. Nothing persists in the background.
//! The model performs no filesystem I/O. It excludes torn sectors, write
//! reordering and transactions with an external service.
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
//! calls. Use `sim::observe` to record byte contents, crash points and
//! recovered application state too. See `examples/refund_recovery.rs`.

use super::fault::{Error, Injector};
use std::io;

/// A fresh log is empty. Use [`Self::restart`] for a known initial image.
#[derive(Debug, Default)]
pub struct Log {
    durable: Vec<u8>,
    pending: Vec<u8>,
}

impl Log {
    /// Open exactly the supplied durable bytes, with no pending writes.
    pub fn restart(durable: impl Into<Vec<u8>>) -> Self {
        Self {
            durable: durable.into(),
            pending: Vec::new(),
        }
    }

    /// Bytes that would survive a crash now.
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
        faults.write(point, &mut self.pending, bytes)
    }

    /// Commit the entire pending suffix, including any incomplete records.
    /// [`Error::Injected`] leaves both buffers unchanged for a retry.
    /// [`Error::ResponseLost`] commits the bytes but loses the reply.
    pub fn sync(&mut self, faults: &mut Injector, point: &str) -> Result<(), Error<io::Error>> {
        faults.call(point, || {
            self.durable.append(&mut self.pending);
            Ok(())
        })
    }

    /// Stop this writer. Only the durable image survives for [`Self::restart`].
    #[must_use]
    pub fn crash(self) -> Vec<u8> {
        self.durable
    }
}
