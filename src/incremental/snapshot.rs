//! A bounded content snapshot for trusted, quiescent Cargo trees. Nothing
//! here executes Cargo, interprets ignore rules or uses modification times.
mod manifest;
pub(super) use manifest::supported;
mod rust;
#[cfg(test)]
mod tests;

use sha2::{Digest, Sha256};
use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    io::{self, Read},
    path::{Component, Path, PathBuf},
};

const MAX_FILE: u64 = 32 * 1024 * 1024;
const MAX_DEPTH: usize = 64;

/// Hash a locked workspace and its local Cargo dependencies, or decline
/// reuse. Each tree must be self-contained apart from declared path
/// dependencies. Reserve its top-level target and .git for outputs.
/// Direct literal Rust includes and module paths are checked lexically.
/// Includes direct literal environment reads, distinguishing absent and
/// empty values. Macro expansion, arbitrary I/O, dynamic environment reads
/// and concurrent changes are outside this snapshot.
///
/// A snapshot covers up to 64 trees and 20,000 entries, 64 levels deep,
/// 32 MiB per file and 128 MiB total. Parse at most 4 MiB of Cargo TOML
/// (256 KiB each), lex 8 MiB of Rust and check 1,024 declared paths.
pub fn workspace(root: &Path) -> Option<[u8; 32]> {
    snapshot(root, false)
}

pub(crate) fn registered_workspace(root: &Path) -> Option<[u8; 32]> {
    snapshot(root, true)
}

fn snapshot(root: &Path, registered: bool) -> Option<[u8; 32]> {
    let root = directory(root)?;
    regular(&root.join("Cargo.toml"))?;
    regular(&root.join("Cargo.lock"))?;
    let mut snapshot = Snapshot {
        hash: Sha256::new_with_prefix(b"verificable.workspace.v1\0"),
        roots: vec![root],
        local_workspace: false,
        location_reads: BTreeSet::new(),
        sources: BTreeMap::new(),
        entries: 20_000,
        bytes: 128 * 1024 * 1024,
        toml_bytes: 4 * 1024 * 1024,
        rust_bytes: 8 * 1024 * 1024,
        references: 1024,
        env: Default::default(),
    };
    // Campaigns run on private copies. Only registered DST can observe
    // the path of the actual checkout or a local dependency at build time.
    let mut index = 0;
    while let Some(root) = snapshot.roots.get(index).cloned() {
        snapshot.location_reads.clear();
        snapshot.sources.clear();
        snapshot.tree(&root)?;
        if registered && snapshot.reads_location(&root) {
            snapshot.record(b'P', &root)?;
        }
        index += 1;
    }
    let mut env = super::Key::new();
    for name in snapshot.env {
        // The CLI keeps its result directory private. The DST build and
        // test use a clean environment and campaign subprocesses remove
        // this variable. A path dependency on Verificable itself contains
        // the lookup, even when the checked code cannot observe its value.
        if name == "VERIFICABLE_INCREMENTAL_DIR" {
            continue;
        }
        env.add(&name);
        if let Some(value) = std::env::var_os(name) {
            env.add([1]).add(value.as_encoded_bytes());
        } else {
            env.add([0]);
        }
    }
    snapshot.hash.update(env.finish());
    Some(snapshot.hash.finalize().into())
}

struct Snapshot {
    hash: Sha256,
    roots: Vec<PathBuf>,
    local_workspace: bool,
    location_reads: BTreeSet<PathBuf>,
    sources: BTreeMap<PathBuf, Vec<PathBuf>>,
    entries: usize,
    bytes: u64,
    toml_bytes: usize,
    rust_bytes: usize,
    references: usize,
    env: BTreeSet<String>,
}

impl Snapshot {
    // Cargo builds a local dependency's library and build script, skipping
    // its dev targets. Still bind a dev directory reached by an explicit
    // crate path, module or include. Every file contributes its bytes.
    fn reads_location(&self, root: &Path) -> bool {
        if self.location_reads.is_empty() {
            return false;
        }
        let dev = ["tests", "examples", "benches"].map(|name| root.join(name));
        let ordinary = |path: &Path| !dev.iter().any(|dir| path.starts_with(dir));
        if root == self.roots[0] || self.location_reads.iter().any(|dir| ordinary(dir)) {
            return true;
        }
        // Only follow edges originating in compilable code. An unrelated
        // example can include another example that reads its manifest.
        let mut pending: Vec<_> = self.sources.keys().filter(|file| ordinary(file)).collect();
        let mut seen = BTreeSet::new();
        while let Some(file) = pending.pop() {
            if !seen.insert(file) {
                continue;
            }
            if !ordinary(file)
                && let Some(dir) = file.parent()
                && self.location_reads.iter().any(|read| read.starts_with(dir))
            {
                return true;
            }
            if let Some(next) = self.sources.get(file) {
                pending.extend(next);
            }
        }
        false
    }

    fn record(&mut self, kind: u8, relative: &Path) -> Option<()> {
        let name = relative.to_str()?;
        #[cfg(windows)]
        let name = name.replace('\\', "/");
        self.hash.update([kind]);
        self.hash.update((name.len() as u64).to_le_bytes());
        self.hash.update(name.as_bytes());
        Some(())
    }

    fn tree(&mut self, root: &Path) -> Option<()> {
        self.hash.update(b"R");
        let mut pending = vec![PathBuf::new()];
        while let Some(dir) = pending.pop() {
            let mut names = Vec::new();
            for entry in fs::read_dir(root.join(&dir)).ok()? {
                self.entries = self.entries.checked_sub(1)?;
                names.push(entry.ok()?.file_name());
            }
            names.sort_unstable();
            for name in names {
                let name = name.to_str()?;
                portable(name)?;
                let relative = dir.join(name);
                if relative.components().count() > MAX_DEPTH {
                    return None;
                }
                let path = root.join(&relative);
                let meta = ordinary(&path)?;
                if dir.as_os_str().is_empty() && reserved(&relative) {
                    if !matches!(name, "target" | ".git")
                        || name == "target" && !meta.is_dir()
                        || meta.is_dir() && !absent(&path.join("Cargo.toml"))
                    {
                        return None;
                    }
                    continue;
                }
                if meta.is_dir() {
                    self.record(b'D', &relative)?;
                    pending.push(relative);
                    continue;
                }
                self.bytes = self.bytes.checked_sub(meta.len())?;
                let bytes = read(&path, &meta)?;
                self.record(b'F', &relative)?;
                #[cfg(unix)]
                let execute = (std::os::unix::fs::MetadataExt::mode(&meta) & 0o111) as u8;
                #[cfg(not(unix))]
                let execute = 0;
                self.hash.update([execute]);
                self.hash.update(meta.len().to_le_bytes());
                self.hash.update(&bytes);
                if name.eq_ignore_ascii_case("Cargo.toml") {
                    (name == "Cargo.toml").then_some(())?;
                    self.manifest(root, path.parent()?, &bytes)?;
                } else if name.ends_with(".rs") {
                    self.rust(root, &path, &bytes)?;
                } else if dir
                    .file_name()
                    .is_some_and(|d| d.eq_ignore_ascii_case(".cargo"))
                    && matches!(name.to_ascii_lowercase().as_str(), "config" | "config.toml")
                {
                    self.config(&bytes)?;
                }
            }
        }
        Some(())
    }
}

fn read(path: &Path, meta: &fs::Metadata) -> Option<Vec<u8>> {
    if !meta.is_file() || meta.len() > MAX_FILE {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize + 1);
    fs::File::open(path)
        .ok()?
        .take(meta.len() + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    (bytes.len() as u64 == meta.len()).then_some(bytes)
}

fn absent(path: &Path) -> bool {
    fs::symlink_metadata(path).is_err_and(|e| e.kind() == io::ErrorKind::NotFound)
}

fn regular(path: &Path) -> Option<()> {
    ordinary(path)?.is_file().then_some(())
}

fn ordinary(path: &Path) -> Option<fs::Metadata> {
    let meta = fs::symlink_metadata(path).ok()?;
    #[cfg(windows)]
    if std::os::windows::fs::MetadataExt::file_attributes(&meta) & 0x400 != 0 {
        return None; // FILE_ATTRIBUTE_REPARSE_POINT
    }
    #[cfg(unix)]
    if meta.is_file() && std::os::unix::fs::MetadataExt::nlink(&meta) != 1 {
        return None;
    }
    (meta.is_file() || meta.is_dir()).then_some(meta)
}

fn reserved(relative: &Path) -> bool {
    relative.iter().next().is_some_and(|name| {
        name.eq_ignore_ascii_case("target") || name.eq_ignore_ascii_case(".git")
    })
}

fn portable(name: &str) -> Option<()> {
    (!name.contains(['\\', ':']) && !name.contains(char::is_control) && !name.ends_with([' ', '.']))
        .then_some(())
}

fn directory(path: &Path) -> Option<PathBuf> {
    if path.as_os_str().is_empty() || path.components().any(|c| c == Component::ParentDir) {
        return None;
    }
    // Strip trailing separators before inspecting the link itself.
    let dir: PathBuf = std::path::absolute(path).ok()?.components().collect();
    if dir.components().count() > MAX_DEPTH * 2 || dir.as_os_str().len() > 4096 {
        return None;
    }
    for parent in dir.ancestors() {
        // The OS supplies these aliases for macOS temporary directories.
        #[cfg(target_os = "macos")]
        if parent != dir && matches!(parent.to_str(), Some("/var" | "/tmp")) {
            continue;
        }
        if let Some(name) = parent.file_name() {
            portable(name.to_str()?)?;
        }
        ordinary(parent)?.is_dir().then_some(())?;
    }
    dir.canonicalize().ok()
}
