//! Reuse completed checks on trusted, deterministic inputs.
//!
//! [`run`] affects only the current thread for the duration of the closure.
//! Normal proof and test entry points use [`Mode::Reuse`] by default.
//! Set `VERIFICABLE_INCREMENTAL=off` to disable result caching or use
//! [`Mode::Refresh`] to force a fresh check and update matching results.
//! Independent repetitions inside mutation and fault trials always run fresh.
//! A hit reports evidence from a previous run. It is not a new execution or
//! a new kernel replay. Only use a directory whose writers you trust.
//!
//! ```no_run
//! use verificable::incremental::{Mode, run};
//!
//! let (result, summary) = run(Mode::Reuse, || {
//!     verificable::verify("pub fn keep(n: u8) -> u8 { n }")
//! });
//! let report = result?;
//! println!("{} reused checks", summary.reused);
//! # Ok::<_, verificable::Error>(())
//! ```
mod identity;
pub(crate) mod lean;
mod snapshot;
mod storage;
#[cfg(test)]
mod tests;
mod trials;

use serde::Serialize;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    cell::{OnceCell, RefCell},
    collections::HashMap,
    path::PathBuf,
    time::Instant,
};

#[doc(hidden)]
pub(crate) use snapshot::registered_workspace;
pub use snapshot::workspace;

/// Whether a previous successful result can satisfy a check.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// Reuse successes with exactly the same inputs and toolchain.
    Reuse,
    /// Invalidate the selected entries, run the checks and save new successes.
    Refresh,
}

#[doc(hidden)]
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Method {
    Lean,
    Pbt,
    Dst,
    Mutate,
    Fault,
}

/// Activity for a single invocation. Counts refer to units of work, not
/// individual generated inputs, theorems or schedules.
#[derive(Debug, Serialize)]
pub struct Summary {
    schema: u8,
    mode: Mode,
    /// Checks started with a usable key but without a reusable result.
    pub executed: usize,
    /// Matching successes read and validated without running the check again.
    pub reused: usize,
    /// Checks for which reuse was unavailable or deliberately disabled.
    pub bypassed: usize,
    /// Successes written by this invocation.
    pub stored: usize,
    /// Theorems returned by new, completed kernel replays in this invocation.
    pub replayed_now: usize,
    /// Theorems backed by a previously completed kernel replay.
    pub reused_theorems: usize,
    units: Vec<Unit>,
    truncated: bool,
}

#[derive(Debug, Serialize)]
struct Unit {
    method: Method,
    name: String,
    status: &'static str,
}

struct Session {
    summary: Summary,
    directory: OnceCell<Option<PathBuf>>,
    identities: HashMap<Method, Option<[u8; 32]>>,
    context: Key,
    deadline: Option<Instant>,
}

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
}

struct Restore(Option<Session>);

impl Drop for Restore {
    fn drop(&mut self) {
        SESSION.set(self.0.take());
    }
}

/// Run a group of checks with an isolated accounting scope. Nested calls
/// restore the outer scope even on unwinding. The cache is in
/// `VERIFICABLE_INCREMENTAL_DIR` or the user's Verificable cache.
pub fn run<T>(mode: Mode, check: impl FnOnce() -> T) -> (T, Summary) {
    let session = Session {
        summary: Summary {
            schema: 1,
            mode,
            executed: 0,
            reused: 0,
            bypassed: 0,
            stored: 0,
            replayed_now: 0,
            reused_theorems: 0,
            units: Vec::new(),
            truncated: false,
        },
        directory: OnceCell::new(),
        identities: HashMap::new(),
        context: Key::new(),
        deadline: None,
    };
    let _restore = Restore(SESSION.replace(Some(session)));
    let result = check();
    (
        result,
        SESSION.take().expect("active incremental scope").summary,
    )
}

/// Read the default policy for a registered check. An absent variable or
/// `on` requests reuse, `fresh` refreshes records, and other explicit values
/// (including `off`) disable result caching.
pub fn default_mode() -> Option<Mode> {
    match std::env::var_os("VERIFICABLE_INCREMENTAL")
        .as_deref()
        .map(std::ffi::OsStr::to_str)
    {
        None | Some(Some("on")) => Some(Mode::Reuse),
        Some(Some("fresh")) => Some(Mode::Refresh),
        _ => None,
    }
}

pub(crate) fn automatic<T>(enabled: bool, check: impl FnOnce() -> T) -> T {
    if !enabled || active() {
        return check();
    }
    let Some(mode) = default_mode() else {
        return check();
    };
    let (result, summary) = run(mode, check);
    if summary.reused > 0 || summary.replayed_now > 0 {
        eprintln!(
            "verificable: incremental executed={} reused={} bypassed={} stored={} replayed_now={} reused_theorems={}",
            summary.executed,
            summary.reused,
            summary.bypassed,
            summary.stored,
            summary.replayed_now,
            summary.reused_theorems
        );
    }
    result
}

#[doc(hidden)]
pub fn active() -> bool {
    SESSION.with_borrow(Option::is_some)
}

/// Toolchain probes for a combined check share its absolute time limit.
#[doc(hidden)]
pub fn limit_probes(deadline: Instant) {
    SESSION.with_borrow_mut(|s| {
        if let Some(s) = s {
            s.deadline = Some(s.deadline.unwrap_or(deadline).min(deadline));
        }
    });
}

pub(crate) fn theorems(count: usize, reused: bool) {
    SESSION.with_borrow_mut(|session| {
        if let Some(session) = session {
            if reused {
                session.summary.reused_theorems += count;
            } else {
                session.summary.replayed_now += count;
            }
        }
    });
}

/// Keep checkpoint I/O separate from measured trials without losing a
/// selected Cargo toolchain or re-enabling a disabled parent cache.
#[doc(hidden)]
pub fn checkpoint<T>(check: impl FnOnce() -> T) -> (T, Summary) {
    let parent = SESSION.with_borrow(|outer| {
        outer.as_ref().map(|s| {
            (
                s.context.clone(),
                s.directory.clone(),
                s.identities.clone(),
                s.deadline,
            )
        })
    });
    run(Mode::Reuse, || {
        if let Some((context, directory, identities, deadline)) = parent {
            SESSION.with_borrow_mut(|inner| {
                let session = inner.as_mut().expect("active checkpoint scope");
                session.context = context;
                session.directory = directory;
                session.identities = identities;
                session.deadline = deadline;
            });
        } else {
            bypass();
        }
        check()
    })
}

#[doc(hidden)]
pub fn reused_theorems() -> bool {
    SESSION.with_borrow(|s| {
        s.as_ref()
            .is_some_and(|session| session.summary.reused_theorems > 0)
    })
}

#[doc(hidden)]
pub fn bind(bytes: &[u8]) {
    SESSION.with_borrow_mut(|session| {
        if let Some(session) = session {
            session.context.add(bytes);
        }
    });
}

/// Force independent retries after an inconclusive batch while keeping the
/// entire attempt in the same accounting scope.
#[doc(hidden)]
pub fn recheck<T>(check: impl FnOnce() -> T) -> T {
    struct RestoreMode(Mode);
    impl Drop for RestoreMode {
        fn drop(&mut self) {
            SESSION.with_borrow_mut(|session| {
                if let Some(s) = session {
                    s.summary.mode = self.0;
                }
            });
        }
    }
    let _restore = SESSION.with_borrow_mut(|session| {
        session
            .as_mut()
            .map(|s| RestoreMode(std::mem::replace(&mut s.summary.mode, Mode::Refresh)))
    });
    check()
}

#[doc(hidden)]
pub fn bypass() {
    SESSION.with_borrow_mut(|session| {
        if let Some(session) = session {
            session.directory = OnceCell::from(None);
        }
    });
}

#[doc(hidden)]
pub fn annotate(value: &mut Value) {
    SESSION.with_borrow(|session| {
        if let Some(session) = session {
            value["incremental"] = serde_json::json!(session.summary);
        }
    });
}

/// Internal interface shared with the Cargo subcommand.
#[doc(hidden)]
#[derive(Clone, Default)]
pub struct Key(Sha256);

impl Key {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add(&mut self, bytes: impl AsRef<[u8]>) -> &mut Self {
        let data = bytes.as_ref();
        self.0.update((data.len() as u64).to_le_bytes());
        self.0.update(data);
        self
    }

    fn finish(self) -> [u8; 32] {
        self.0.finalize().into()
    }
}

#[doc(hidden)]
pub struct Entry {
    file: Option<PathBuf>,
    position: Option<usize>,
    read: bool,
}

impl Entry {
    pub fn new(method: Method, name: &str, key: Option<Key>) -> Self {
        SESSION.with_borrow_mut(|session| {
            let Some(session) = session else {
                return Self {
                    file: None,
                    position: None,
                    read: false,
                };
            };
            let file = key.and_then(|mut key| {
                let dir = session.directory.get_or_init(storage::directory).as_ref()?;
                let identity = session
                    .identities
                    .entry(method)
                    .or_insert_with(|| identity::fingerprint(method, session.deadline));
                key.add(identity.as_ref()?)
                    .add(session.context.clone().finish())
                    .add(name);
                let path = storage::path(dir, key.finish());
                if session.summary.mode == Mode::Refresh && !storage::invalidate(&path) {
                    return None;
                }
                Some(path)
            });
            let summary = &mut session.summary;
            let status = if file.is_some() {
                summary.executed += 1;
                "executed"
            } else {
                summary.bypassed += 1;
                "bypassed"
            };
            let position = if summary.units.len() < 512 {
                summary.units.push(Unit {
                    method,
                    name: name.chars().take(160).collect(),
                    status,
                });
                Some(summary.units.len() - 1)
            } else {
                summary.truncated = true;
                None
            };
            Self {
                file,
                position,
                read: summary.mode == Mode::Reuse,
            }
        })
    }

    pub fn lookup<T>(&mut self, decode: impl FnOnce(&Value) -> Option<T>) -> Option<T> {
        if !std::mem::take(&mut self.read) {
            return None;
        }
        let value = storage::read(self.file.as_deref()?)?;
        let hit = decode(&value)?;
        SESSION.with_borrow_mut(|session| {
            let summary = &mut session.as_mut()?.summary;
            summary.executed = summary.executed.checked_sub(1)?;
            summary.reused += 1;
            if let Some(unit) = self.position.and_then(|i| summary.units.get_mut(i)) {
                unit.status = "reused";
            }
            Some(())
        })?;
        self.file = None;
        Some(hit)
    }

    pub fn store(&self, value: &Value) {
        if let Some(path) = &self.file
            && storage::write(path, value).is_ok()
        {
            SESSION.with_borrow_mut(|session| {
                if let Some(session) = session {
                    session.summary.stored += 1;
                }
            });
        }
    }
}
