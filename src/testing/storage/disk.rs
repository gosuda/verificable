use super::Crash;
use crate::testing::sim;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{ErrorKind, Result},
};

#[derive(Debug, Default)]
struct File {
    durable: Vec<u8>,
    live: Vec<u8>,
    // Later writes may overlap earlier ones. Retain each original payload.
    writes: Vec<(usize, Vec<u8>)>,
}

/// A single in-memory directory with separate data and name durability.
///
/// * [`sync_file`](Self::sync_file) commits the data of just one file.
///   [`sync_dir`](Self::sync_dir) commits all creates and renames together.
///   A crash always restores the last synced directory. For example, to
///   replace a file, write a temporary file, sync it, rename it over the
///   destination and sync the directory.
/// * Surviving writes to a file apply in issue order. Lost overwrites leave
///   the previous bytes intact. A write past the end fills the gap with
///   zeros. File length includes those zeros.
/// * Capacity covers live lengths, including files still reachable through
///   the synced directory. It excludes metadata and the simulator's own
///   copies. Keep the disk and number of writes small.
/// * Paths are single names. There are no open descriptors, links, deletes,
///   background writes, partial syncs or device-specific guarantees.
#[derive(Debug)]
pub struct Disk {
    capacity: usize,
    names: BTreeMap<String, usize>,
    directory: BTreeMap<String, usize>,
    files: BTreeMap<usize, File>,
}

impl Disk {
    /// Start with an empty directory and a byte budget.
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity,
            names: BTreeMap::new(),
            directory: BTreeMap::new(),
            files: BTreeMap::new(),
        }
    }

    /// Create a new empty file. Its name is volatile until a directory sync.
    pub fn create(&mut self, name: &str) -> Result<()> {
        validate(name)?;
        if self.names.contains_key(name) {
            return Err(ErrorKind::AlreadyExists.into());
        }
        let id = match self.files.last_key_value() {
            Some((&last, _)) => last.checked_add(1).ok_or(ErrorKind::StorageFull)?,
            None => 0,
        };
        self.files.insert(id, File::default());
        self.names.insert(name.into(), id);
        Ok(())
    }

    /// Move the source to the destination, replacing any existing file.
    /// Neither the file data nor the directory is synced by this call.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let id = self.lookup(from)?;
        validate(to)?;
        self.names.remove(from);
        self.names.insert(to.into(), id);
        self.reclaim();
        Ok(())
    }

    /// Read the current contents, including unsynced changes.
    pub fn read(&self, name: &str) -> Result<&[u8]> {
        Ok(&self.files[&self.lookup(name)?].live)
    }

    /// Snapshot the current contents. When polled inside [`sim::Runtime`],
    /// schedule either a clean read or a flip of the selected byte's low
    /// bit. The underlying data stays unchanged. A missing file or invalid
    /// offset makes no choice. The future owns its snapshot so it can be
    /// awaited after [`Process::with_disk`](sim::restart::Process::with_disk).
    pub fn read_with_corruption(
        &self,
        name: &str,
        offset: usize,
    ) -> impl Future<Output = Result<Vec<u8>>> + use<> {
        let snapshot = self.read(name).map(<[u8]>::to_vec);
        let name = name.to_owned();
        async move {
            let mut bytes = snapshot?;
            let byte = bytes.get_mut(offset).ok_or(ErrorKind::InvalidInput)?;
            let flip = sim::choose(2).await;
            *byte ^= flip as u8;
            sim::observe(format!(
                "storage read {name:?} offset={offset} flip={flip} bytes={bytes:?}"
            ));
            Ok(bytes)
        }
    }

    /// Stage a write to an existing file. If the end offset overflows
    /// or the disk is full, no bytes change and no write is staged.
    pub fn write_at(&mut self, name: &str, offset: usize, bytes: &[u8]) -> Result<()> {
        let id = self.lookup(name)?;
        if bytes.is_empty() {
            return Ok(());
        }
        let end = offset
            .checked_add(bytes.len())
            .ok_or(ErrorKind::InvalidInput)?;
        let used: usize = self.files.values().map(|f| f.live.len()).sum();
        let file = self.files.get_mut(&id).unwrap();
        let growth = end.saturating_sub(file.live.len());
        if growth > self.capacity - used {
            return Err(ErrorKind::StorageFull.into());
        }
        file.live
            .try_reserve(growth)
            .map_err(|_| ErrorKind::OutOfMemory)?;
        file.live.resize(file.live.len().max(end), 0);
        file.live[offset..end].copy_from_slice(bytes);
        file.writes.push((offset, bytes.to_vec()));
        Ok(())
    }

    /// Commit all pending writes to this file. To model a failed sync or
    /// lost reply, use `faults.call("sync", || disk.sync_file("data"))`.
    /// Failure before the call leaves all writes pending.
    pub fn sync_file(&mut self, name: &str) -> Result<()> {
        let id = self.lookup(name)?;
        let file = self.files.get_mut(&id).unwrap();
        file.durable.clone_from(&file.live);
        file.writes.clear();
        Ok(())
    }

    /// Commit the current names. This does not flush file contents.
    pub fn sync_dir(&mut self) {
        self.directory.clone_from(&self.names);
        self.reclaim();
    }

    /// Consume this disk in [`sim::Runtime`] and return a clean restart
    /// image. The scheduler visits files by creation order, then writes by
    /// issue order. Case replay compares the decisions and recovered data
    /// with [`sim::Runtime::state`].
    pub async fn crash_with(mut self, crash: Crash) -> Self {
        sim::observe(format!(
            "storage disk crash {crash:?} names={:?} synced={:?}",
            self.names, self.directory
        ));
        for (id, file) in &mut self.files {
            sim::observe(format!("storage file {id} durable={:?}", file.durable));
            for (offset, bytes) in file.writes.drain(..) {
                crash.apply(&mut file.durable, offset, &bytes).await;
            }
            file.live.clone_from(&file.durable);
        }
        self.names.clone_from(&self.directory);
        self.reclaim();
        self.observe("recovered");
        self
    }

    pub(in crate::testing) fn observe(&self, phase: &str) {
        let contents: BTreeMap<_, _> = self
            .names
            .iter()
            .map(|(name, id)| (name, &self.files[id].live))
            .collect();
        sim::observe(format!(
            "storage disk {phase} capacity={} files={contents:?}",
            self.capacity
        ));
    }

    fn lookup(&self, name: &str) -> Result<usize> {
        validate(name)?;
        self.names
            .get(name)
            .copied()
            .ok_or(ErrorKind::NotFound.into())
    }

    fn reclaim(&mut self) {
        let linked: BTreeSet<_> = self
            .names
            .values()
            .chain(self.directory.values())
            .copied()
            .collect();
        self.files.retain(|id, _| linked.contains(id));
    }
}

fn validate(name: &str) -> Result<()> {
    if matches!(name, "" | "." | "..") || name.contains(['/', '\0']) {
        return Err(ErrorKind::InvalidInput.into());
    }
    Ok(())
}
