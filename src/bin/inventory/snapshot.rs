//! Cargo can run build scripts even for a cfg query. Keep those writes away
//! from the sources we intend to measure. This is not a sandbox.
use super::{Failure, input, tool};
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    env, fs,
    path::{Path, PathBuf},
};

pub(super) struct Snapshot {
    original: PathBuf,
    pub root: PathBuf,
    canonical_root: PathBuf,
    digests: BTreeMap<PathBuf, [u8; 32]>,
}

// Do not silently drop a parent's rustflags when moving a workspace,
// or pick up new configuration from a temporary directory.
fn check_parents(root: &Path) -> Result<(), Failure> {
    let home = env::var_os("CARGO_HOME")
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|p| p.join(".cargo")));
    for parent in root.ancestors().skip(1) {
        let settings = parent.join(".cargo");
        if home.as_ref() != Some(&settings)
            && (settings.join("config").exists() || settings.join("config.toml").exists())
            || parent.join("rust-toolchain").exists()
            || parent.join("rust-toolchain.toml").exists()
        {
            return Err(input(
                "Cannot reproduce Cargo or toolchain settings above the workspace.",
            ));
        }
    }
    Ok(())
}

impl Snapshot {
    pub fn copy(original: PathBuf, root: PathBuf) -> Result<Self, Failure> {
        if root.starts_with(&original) {
            return Err(input("Choose a temporary directory outside the workspace."));
        }
        check_parents(&original)?;
        check_parents(&root)?;
        if !original.join("Cargo.lock").is_file() {
            return Err(input(
                "Inventory needs a current workspace Cargo.lock for --locked --offline.",
            ));
        }
        let mut digests = BTreeMap::new();
        let mut pending = vec![PathBuf::new()];
        let mut bytes = 0u64;
        let failed = |_| tool("Cannot copy the Cargo workspace.");
        while let Some(dir) = pending.pop() {
            fs::create_dir(root.join(&dir)).map_err(failed)?;
            for entry in fs::read_dir(original.join(&dir)).map_err(failed)? {
                let entry = entry.map_err(failed)?;
                if matches!(entry.file_name().to_str(), Some(".git" | ".hg" | ".svn")) {
                    continue;
                }
                let path = dir.join(entry.file_name());
                let from = entry.path();
                let meta = from.symlink_metadata().map_err(failed)?;
                if meta.is_dir() {
                    if path != Path::new("target") {
                        pending.push(path);
                    }
                    continue;
                }
                if !meta.is_file() || path.to_str().is_none_or(|s| s.contains(char::is_control)) {
                    return Err(input(
                        "Expected regular workspace files with UTF-8 paths and no symlinks.",
                    ));
                }
                bytes = bytes.saturating_add(meta.len());
                if bytes > 128 * 1024 * 1024 || digests.len() >= 20_000 {
                    return Err(input("Workspace copy exceeds 128 MiB or 20,000 files."));
                }
                let to = root.join(&path);
                fs::copy(&from, &to).map_err(failed)?;
                digests.insert(path, Sha256::digest(fs::read(to).map_err(failed)?).into());
            }
        }
        Ok(Self {
            original,
            canonical_root: root.canonicalize().map_err(failed)?,
            root,
            digests,
        })
    }

    // Cargo and canonicalize need not use the same Windows path prefix.
    pub fn relative(&self, canonical: &Path) -> Option<String> {
        let path = canonical.strip_prefix(&self.canonical_root).ok()?;
        self.digests.contains_key(path).then_some(())?;
        Some(path.to_str()?.replace(std::path::MAIN_SEPARATOR, "/"))
    }

    // Also compare the very bytes passed to the parser. A later confirm()
    // alone cannot detect a temporary rewrite that was already restored.
    pub fn matches(&self, canonical: &Path, digest: &[u8]) -> bool {
        canonical
            .strip_prefix(&self.canonical_root)
            .ok()
            .and_then(|path| self.digests.get(path))
            .is_some_and(|expected| digest == expected)
    }

    // A generated or rewritten file cannot silently stand for checked-in
    // source. New files are handled separately by the module inventory.
    pub fn confirm(&self) -> Result<(), Failure> {
        let changed = || tool("Workspace inputs changed during the inventory.");
        for (path, expected) in &self.digests {
            for base in [&self.root, &self.original] {
                let file = base.join(path);
                if !file.symlink_metadata().is_ok_and(|m| m.is_file())
                    || Sha256::digest(fs::read(file).map_err(|_| changed())?).as_slice() != expected
                {
                    return Err(changed());
                }
            }
        }
        Ok(())
    }
}
