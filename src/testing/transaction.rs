//! A small, versioned key-value store for overlapping transactions in [`sim`].
//!
//! Start a fresh [`Store`] inside each simulated path. Clone its handle
//! for each task. [`Store::begin`] takes a snapshot. Reads see that snapshot
//! plus the transaction's own writes. Commit suspends for a scheduler
//! decision before validation and publication, so another transaction can
//! begin or commit first. Validation and publication run in one poll.
//!
//! ```
//! use verificable::testing::{
//!     cases::{Cases, Status}, history::Verdict, sim,
//!     transaction::{Commit, Isolation, Store},
//! };
//!
//! let report = Cases::fixed([()]).check("transfer", |_| sim::Runtime::new(async {
//!     let store = Store::new(Isolation::Serializable, [('a', 5), ('b', 0)]);
//!     let mut tx = store.begin();
//!     let balance = tx.read(&'a').unwrap();
//!     tx.write('a', balance - 2);
//!     tx.write('b', 2);
//!     assert_eq!(tx.commit().await, Commit::Committed);
//!     assert_eq!(store.snapshot(), [('a', 3), ('b', 2)].into());
//!     assert_eq!(store.check_serializable(1).verdict, Verdict::Witness(vec![0]));
//!     Ok(())
//! }), sim::Runtime::state);
//! assert_eq!(report.status, Status::Passed);
//! ```
//!
//! The checks use the store's record of what actually applied. A client
//! only sees [`Commit`]. Use [`super::history::History::unknown`] in a
//! separate client history for a lost result. Check application invariants
//! too. A legal snapshot history can still pay more than a refund limit.
//!
//! This model covers point reads and writes. It excludes SQL, query plans,
//! range reads, locks, external side effects and database-specific behavior.
//! Use small, independent clones and deterministic, complete `Debug`
//! representations. Creating a store and running transactions record
//! observations for case replay and panic outside a simulated task.
//! Also record relevant application state with [`sim::observe`].
//! Run `cargo run --locked --features tokio --example transactions`
//! for overlapping refunds, unknown commits and replay.
//!
//! # Wrap a database call with a fault plan
//!
//! `cargo verificable fault --run` only injects into supported functions
//! with `io::Error`, `String` or `&'static str` errors. It skips a database
//! library's own error type. Use [`super::fault::Plan`] and wrap the call
//! explicitly with `call` or `call_async`. Keep the same injector across
//! retries within a path. Check `finish()` and the resulting database state.
//!
//! ```
//! use verificable::testing::fault::{Action, Error, Plan};
//!
//! #[derive(Debug, PartialEq)]
//! struct DatabaseError;
//!
//! let plan = Plan::new().on("refund.commit", 1, Action::LoseResponse);
//! let mut faults = plan.injector().unwrap();
//! let mut paid = 0;
//! let result = faults.call("refund.commit", || {
//!     paid += 70;
//!     Ok::<_, DatabaseError>(())
//! });
//! assert_eq!(result, Err(Error::ResponseLost));
//! faults.finish().unwrap();
//! assert_eq!(paid, 70);
//! ```
//!
//! `Action::Fail` skips the call. `Action::LoseResponse` drops a successful
//! reply. Model both injected connection failures as unknown to the client,
//! preserving a real `Error::Operation` separately. See
//! `tests/transactions_sqlite.rs` for the same retry cases on a simulated
//! store and a local database on macOS. The Tokio engine retries the input
//! only. It cannot control database scheduling.

mod check;

pub use check::SnapshotError;

use self::check::{Access, Journal};
use super::{history::Report, sim};
use serde::{Deserialize, Serialize};
use std::{cell::RefCell, collections::BTreeMap, fmt::Debug, rc::Rc};

/// Both levels publish the complete write set or none of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Isolation {
    /// One serial order must explain all reads and the final values.
    /// The check preserves the real-time order of non-overlapping
    /// transactions (strict serializability). This store
    /// conservatively rejects a commit if a key it read or wrote changed
    /// since begin, even if a different serial order would have worked.
    Serializable,
    /// Each transaction reads the committed state at begin and its own
    /// writes. Overlapping transactions cannot both commit writes to the
    /// same key. Writers of disjoint keys can both commit after reading
    /// the same data, even when no serial order explains those reads.
    Snapshot,
}

/// The only commit result available to the client.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[must_use]
pub enum Commit {
    Committed,
    /// The store rejected the attempt. None of its writes took effect.
    Rejected,
    /// The connection failed. Either all writes took effect or none did.
    Unknown,
}

/// Choices for [`Transaction::commit_with`]. The scheduler selects one.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum CommitAction {
    /// Commit if validation succeeds. Report a conflict as a rejection.
    Apply,
    /// Reject even a conflict-free transaction.
    Reject,
    /// Lose a successful reply. A validation failure still returns a rejection.
    LoseResponse,
    /// Break the connection before applying anything.
    Disconnect,
}

#[derive(Debug)]
struct Row<V> {
    version: u64,
    value: V,
}

struct Database<K, V> {
    isolation: Isolation,
    version: u64,
    rows: BTreeMap<K, Row<V>>,
    journal: Journal<K, V>,
}

impl<K: Ord + Clone, V: Clone> Database<K, V> {
    fn values(&self) -> BTreeMap<K, V> {
        self.rows
            .iter()
            .map(|(k, row)| (k.clone(), row.value.clone()))
            .collect()
    }
}

/// Clones share committed data and a single log within a simulation path.
#[derive(Clone)]
pub struct Store<K, V>(Rc<RefCell<Database<K, V>>>);

impl<K: Ord + Clone + Debug, V: Clone + Debug> Store<K, V> {
    /// Start at version zero. The last initial value for a key wins.
    pub fn new(isolation: Isolation, initial: impl IntoIterator<Item = (K, V)>) -> Self {
        let initial: BTreeMap<_, _> = initial.into_iter().collect();
        let rows = initial
            .iter()
            .map(|(key, value)| {
                (
                    key.clone(),
                    Row {
                        version: 0,
                        value: value.clone(),
                    },
                )
            })
            .collect();
        sim::observe(format!("store {isolation:?} {rows:?}"));
        Self(Rc::new(RefCell::new(Database {
            isolation,
            version: 0,
            rows,
            journal: Journal::new(initial),
        })))
    }

    /// Capture all committed values. No lock or borrow spans a yield.
    pub fn begin(&self) -> Transaction<K, V> {
        let mut db = self.0.borrow_mut();
        let snapshot = db.values();
        let index = db.journal.begin();
        sim::observe(format!("transaction {index} begin version {}", db.version));
        Transaction {
            store: self.clone(),
            index,
            start: db.version,
            snapshot,
            writes: BTreeMap::new(),
            accesses: Vec::new(),
            reads: Vec::new(),
        }
    }

    /// Inspect committed values, excluding every transaction's private writes.
    pub fn snapshot(&self) -> BTreeMap<K, V> {
        self.0.borrow().values()
    }

    /// The last committed write to this key, including a same-value write.
    /// Every key in one commit gets the same new version. Missing keys
    /// have no version.
    pub fn version(&self, key: &K) -> Option<u64> {
        self.0.borrow().rows.get(key).map(|row| row.version)
    }

    /// Check each whole transaction as one operation, including all read
    /// results. Rejected and rolled back attempts publish no writes.
    /// [`super::history::History::check`] also enforces real-time order.
    /// The budget counts attempted transitions, not individual accesses.
    pub fn check_serializable(&self, budget: usize) -> Report<BTreeMap<K, V>, Vec<Option<V>>>
    where
        V: Eq,
    {
        let db = self.0.borrow();
        db.journal.serializable(db.values(), budget)
    }

    /// Check reads against each begin snapshot, check that concurrent
    /// writers never both committed a common key, and compare final values.
    /// The recorded boundaries fix the snapshots, so no search is needed.
    pub fn check_snapshot(&self) -> Result<(), SnapshotError<K, V>>
    where
        V: Eq,
    {
        let db = self.0.borrow();
        db.journal.snapshot(db.values())
    }
}

/// One attempt. Dropping it without an outcome discards its writes and
/// leaves the store's history pending, including cancellation during commit.
#[must_use = "commit or roll back the transaction to record an outcome"]
pub struct Transaction<K, V> {
    store: Store<K, V>,
    index: usize,
    start: u64,
    snapshot: BTreeMap<K, V>,
    writes: BTreeMap<K, V>,
    accesses: Vec<Access<K, V>>,
    reads: Vec<Option<V>>,
}

impl<K: Ord + Clone + Debug, V: Clone + Debug> Transaction<K, V> {
    /// Zero-based ID in the store's history, assigned in begin order.
    pub fn id(&self) -> u64 {
        self.index as u64
    }

    /// Read the most recent private write or the value at begin.
    pub fn read(&mut self, key: &K) -> Option<V> {
        let value = self
            .writes
            .get(key)
            .or_else(|| self.snapshot.get(key))
            .cloned();
        sim::observe(format!(
            "transaction {} read {key:?} = {value:?}",
            self.index
        ));
        self.accesses.push(Access::Read(key.clone()));
        self.reads.push(value.clone());
        value
    }

    /// Stage a replacement. Even a blind write participates in validation.
    pub fn write(&mut self, key: K, value: V) {
        sim::observe(format!(
            "transaction {} write {key:?} = {value:?}",
            self.index
        ));
        self.accesses
            .push(Access::Write(key.clone(), value.clone()));
        self.writes.insert(key, value);
    }

    /// Discard all private writes and end the attempt.
    pub fn rollback(self) {
        sim::observe(format!("transaction {} rollback", self.index));
        self.store
            .0
            .borrow_mut()
            .journal
            .finish(self.index, self.accesses, self.reads, false);
    }

    /// Schedule an ordinary commit. The order of competing commits
    /// determines which transaction can publish conflicting writes.
    pub async fn commit(self) -> Commit {
        self.commit_with(&[CommitAction::Apply]).await
    }

    /// Schedule the commit with one of the supplied actions. For example,
    /// `&[CommitAction::LoseResponse, CommitAction::Disconnect]` explores
    /// both causes of an unknown result on a conflict-free attempt.
    ///
    /// # Panics
    ///
    /// Panics if `actions` is empty or called outside a simulated task.
    pub async fn commit_with(self, actions: &[CommitAction]) -> Commit {
        let id = self.index;
        sim::observe(format!("transaction {id} commit {actions:?}"));
        let action = actions[sim::choose(actions.len()).await];
        let mut db = self.store.0.borrow_mut();
        let changed = |key: &K| db.rows.get(key).is_some_and(|row| row.version > self.start);
        let conflict = self.writes.keys().any(changed)
            || (db.isolation == Isolation::Serializable
                && self
                    .accesses
                    .iter()
                    .any(|op| matches!(op, Access::Read(key) if changed(key))));
        let (result, applied) = match action {
            CommitAction::Disconnect => (Commit::Unknown, false),
            CommitAction::Reject => (Commit::Rejected, false),
            _ if conflict => (Commit::Rejected, false),
            CommitAction::Apply => (Commit::Committed, true),
            CommitAction::LoseResponse => (Commit::Unknown, true),
        };
        if applied && !self.writes.is_empty() {
            db.version += 1;
            let version = db.version;
            for (key, value) in self.writes {
                db.rows.insert(key, Row { version, value });
            }
        }
        db.journal.finish(id, self.accesses, self.reads, applied);
        sim::observe(format!(
            "transaction {id} {action:?} conflict={conflict} {result:?} applied={applied} rows={:?}",
            db.rows
        ));
        result
    }
}
