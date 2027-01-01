//! A success can be reused only after this run checked the saved inputs.
//! Refresh the content comparison at lookup, publication and final reporting.
use super::{Database, Error, storage::Case};
use crate::{
    guard::MAX_BYTES,
    incremental::Key,
    testing::{Class, Method, MethodStatus, Status, TestReport, analyze::Function},
};
use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fs::{self, File},
    io::Read,
    rc::Rc,
    time::{Duration, Instant},
};

const MAX_REPLAYS: usize = 128;

pub(super) struct Entry {
    pub name: String,
    key: String,
    id: Option<String>,
    pub cases: Vec<Case>,
    pub failed: Cell<bool>,
    changed: Cell<bool>,
}

pub(in crate::testing) struct Snapshot {
    database: Database,
    entries: Vec<Entry>,
    source: fs::Metadata,
    #[cfg(not(unix))]
    source_text: String,
    source_changed: Cell<bool>,
    start: Instant,
    timeout: Duration,
}

fn changed() -> Error {
    Error::Evidence("source or private examples changed during testing. Run the test again".into())
}

impl Snapshot {
    pub fn load(
        database: &Database,
        source: &str,
        report: &TestReport,
        selected: &[&Function],
        start: Instant,
        timeout: Duration,
    ) -> Result<Rc<Self>, Error> {
        database.directory.check(false)?;
        if !fs::symlink_metadata(&database.file)?.is_file() {
            return Err(changed());
        }
        let file = File::open(&database.file)?;
        let metadata = file.metadata()?;
        if !metadata.is_file() || metadata.len() != source.len() as u64 {
            return Err(changed());
        }
        let mut text = String::new();
        file.take(MAX_BYTES as u64 + 1).read_to_string(&mut text)?;
        if text != source {
            return Err(changed());
        }
        let mut snapshot = Self {
            database: database.clone(),
            entries: Vec::new(),
            source: metadata,
            #[cfg(not(unix))]
            source_text: text,
            source_changed: Cell::new(false),
            start,
            timeout,
        };
        let mut names = BTreeMap::new();
        for (target, function) in report.targets.iter().zip(selected) {
            let direct = target.status == Status::Incomplete
                && function
                    .plan
                    .as_ref()
                    .is_ok_and(|plan| plan.overlap.is_none() && !plan.uses_tokio)
                && !target.classes.contains(&Class::Async)
                && !target.classes.contains(&Class::Unsafe)
                && matches!(target.methods.as_slice(), [run] if run.method == Method::Pbt
                    && run.status == MethodStatus::Missing && run.reason.is_none());
            names
                .entry(&target.name)
                .and_modify(|v| *v = false)
                .or_insert(direct);
        }
        let mut total = 0;
        for (name, direct) in names {
            if !direct {
                continue;
            }
            snapshot.remaining()?;
            let key = database.key(name);
            let (id, cases) = database.load(&key)?;
            total += cases.len();
            if total > MAX_REPLAYS {
                return Err(Error::Evidence(
                    "more than 128 private examples selected. Select one function at a time".into(),
                ));
            }
            snapshot.entries.push(Entry {
                name: name.clone(),
                key,
                id,
                cases,
                failed: Cell::new(false),
                changed: Cell::new(false),
            });
        }
        Ok(Rc::new(snapshot))
    }

    pub fn remaining(&self) -> Result<Duration, Error> {
        let left = self.timeout.saturating_sub(self.start.elapsed());
        if left.is_zero() {
            return Err(Error::Timeout("examples"));
        }
        Ok(left)
    }

    fn find(&self, name: &str) -> Option<usize> {
        self.entries
            .binary_search_by(|e| e.name.as_str().cmp(name))
            .ok()
    }

    pub(super) fn get(&self, name: &str) -> Option<&Entry> {
        self.find(name).map(|i| &self.entries[i])
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub(super) fn single_target(&self) -> Option<(&Database, &Entry)> {
        let [one] = self.entries.as_slice() else {
            return None;
        };
        Some((&self.database, one))
    }

    pub fn has_cases(&self) -> bool {
        self.entries.iter().any(|e| e.id.is_some())
    }

    fn stable(&self, entry: &Entry) -> bool {
        if !entry.changed.get() && !self.database.unchanged(&entry.key, &entry.id) {
            entry.changed.set(true);
        }
        !entry.changed.get()
    }

    fn can_cache(&self, entry: &Entry) -> bool {
        if entry.failed.get() || self.remaining().is_err() || !self.current_source() {
            return false;
        }
        // A record can keep the same bytes when its parent is replaced or
        // made public. Reject the hit and any later store on this snapshot.
        if self.database.directory.check(false).is_err() {
            entry.changed.set(true);
        }
        self.stable(entry) && self.remaining().is_ok()
    }

    pub fn current_source(&self) -> bool {
        if !self.source_changed.get() && !self.matches_source() {
            self.source_changed.set(true);
        }
        !self.source_changed.get()
    }

    fn matches_source(&self) -> bool {
        let Ok(now) = fs::symlink_metadata(&self.database.file) else {
            return false;
        };
        if !now.is_file()
            || now.len() != self.source.len()
            || !now
                .modified()
                .is_ok_and(|time| self.source.modified().ok() == Some(time))
        {
            return false;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            now.dev() == self.source.dev()
                && now.ino() == self.source.ino()
                && now.ctime() == self.source.ctime()
                && now.ctime_nsec() == self.source.ctime_nsec()
        }
        #[cfg(not(unix))]
        {
            // A replacement can preserve both length and modification time.
            let mut text = String::new();
            File::open(&self.database.file)
                .and_then(|file| file.take(MAX_BYTES as u64 + 1).read_to_string(&mut text))
                .is_ok()
                && text == self.source_text
        }
    }

    pub fn validate(&self) -> Result<(), Error> {
        self.remaining()?;
        self.database.directory.check(false)?;
        if !self.current_source() || self.entries.iter().any(|e| !self.stable(e)) {
            return Err(changed());
        }
        self.remaining().map(drop)
    }

    pub fn scoped<T>(self: &Rc<Self>, run: impl FnOnce() -> T) -> T {
        struct Restore(Option<Rc<Snapshot>>);
        impl Drop for Restore {
            fn drop(&mut self) {
                ACTIVE.set(self.0.take());
            }
        }
        let _restore = Restore(ACTIVE.replace(Some(Rc::clone(self))));
        run()
    }
}

thread_local! {
    static ACTIVE: RefCell<Option<Rc<Snapshot>>> = const { RefCell::new(None) };
}

#[derive(Clone, Copy)]
pub(in crate::testing) struct Binding(Option<usize>);

impl Binding {
    pub(in crate::testing) fn attach(name: &str, key: &mut Key) -> Option<Self> {
        ACTIVE.with_borrow(|scope| {
            let Some(snapshot) = scope else {
                return Some(Self(None));
            };
            let index = snapshot.find(name)?;
            if let Some(id) = &snapshot.entries[index].id {
                key.add("examples/v1").add(id);
            }
            Some(Self(Some(index)))
        })
    }

    pub(in crate::testing) fn valid(self) -> bool {
        let Some(index) = self.0 else {
            return true;
        };
        ACTIVE.with_borrow(|scope| {
            scope.as_ref().is_some_and(|snapshot| {
                snapshot
                    .entries
                    .get(index)
                    .is_some_and(|entry| snapshot.can_cache(entry))
            })
        })
    }
}

#[cfg(all(test, any(unix, windows)))]
mod tests {
    use super::*;
    use crate::testing::{Edition, Tester, analyze};
    use serde_json::json;
    use std::panic::{AssertUnwindSafe, catch_unwind};

    #[test]
    fn a_changed_record_cannot_supply_or_receive_a_hit_and_scopes_unwind() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("input.rs");
        let source = "fn left(x: i8) -> i8 { x } fn right(x: i8) -> i8 { x }";
        fs::write(&path, source).unwrap();
        let load = |directory: &str| {
            let db = Database::open(&path, Edition::Rust2024, Some(&root.path().join(directory)))
                .unwrap()
                .unwrap();
            let file = analyze::analyze(source).unwrap();
            let tester = Tester::default();
            let (report, functions) = tester.prepare(&file, None, false).unwrap();
            Snapshot::load(
                &db,
                source,
                &report,
                &functions,
                Instant::now(),
                tester.verifier.timeout,
            )
            .unwrap()
        };
        let outer = load("outer");
        let inner = load("inner");
        let attach = |name| Binding::attach(name, &mut Key::new()).unwrap();
        outer.scoped(|| {
            let left = attach("left");
            let right = attach("right");
            assert!(left.valid() && right.valid());
            let failure = json!({
                "kind":"function_panicked", "method":"pbt", "message":"message",
                "input":{"x":"0"}, "result":null, "order":[], "replay":"v1-00",
                "reproduced":true,
            });
            outer.database.save("left", "v1-00", &failure).unwrap();
            assert!(!left.valid() && right.valid());
            assert!(outer.validate().is_err());
            // A nested test can have the same target name in a different
            // private directory. Unwinding must restore the previous binding.
            let result = catch_unwind(AssertUnwindSafe(|| {
                inner.scoped(|| {
                    if attach("left").valid() {
                        panic!("end the nested test");
                    }
                });
            }));
            assert!(result.is_err());
            assert!(!left.valid() && right.valid());
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                // Reading identical bytes from a directory which has just
                // become public must not admit a cached success.
                let dir = &outer.database.directory.path;
                fs::set_permissions(dir, fs::Permissions::from_mode(0o755)).unwrap();
                assert!(!right.valid());
                fs::set_permissions(dir, fs::Permissions::from_mode(0o700)).unwrap();
                assert!(!right.valid());
            }
            inner.scoped(|| assert!(attach("right").valid()));
            let replacement = root.path().join("replacement.rs");
            fs::write(&replacement, source.replace("i8", "u8")).unwrap();
            fs::rename(&replacement, &path).unwrap();
            inner.scoped(|| assert!(!attach("right").valid()));
        });
        assert!(attach("left").valid());
        assert!(ACTIVE.with_borrow(Option::is_none));
    }
}
