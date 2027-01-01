//! One bounded, data-only record per unit. A checksum detects accidental
//! damage. Anyone allowed to publish records is part of the trust boundary.
use super::Key;
use crate::workspace;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
};
use tempfile::NamedTempFile;

const LIMIT: u64 = 1 << 20;

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Record {
    schema: u8,
    key: String,
    result: Value,
    checksum: String,
}

#[cfg(unix)]
fn owned(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    let user = rustix::process::geteuid().as_raw();
    [0, user].contains(&meta.uid())
        && meta.mode() & 0o002 == 0
        && (meta.mode() & 0o020 == 0 || meta.gid() == 0 || workspace::own_group(meta.gid(), user))
}

#[cfg(not(unix))]
fn owned(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    true
}

fn trusted(dir: &Path) -> Option<()> {
    for parent in dir.ancestors() {
        let meta = fs::symlink_metadata(parent).ok()?;
        if !meta.is_dir() {
            return None;
        }
        if !owned(&meta) {
            // A private, already existing child of a sticky system temp
            // directory cannot be replaced by another unprivileged user.
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if parent != dir && meta.uid() == 0 && meta.mode() & 0o1000 != 0 {
                    continue;
                }
            }
            return None;
        }
    }
    Some(())
}

pub(super) fn directory() -> Option<PathBuf> {
    let path = match env::var_os("VERIFICABLE_INCREMENTAL_DIR") {
        Some(path) => PathBuf::from(path),
        None => workspace::shared_cache()
            .ok()?
            .join("verificable/incremental/v1"),
    };
    if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
        return None;
    }
    let mut dir = PathBuf::new();
    for part in path.components() {
        dir.push(part);
        // The drive name alone is relative to its current directory. Inspect
        // the absolute root once RootDir has been appended.
        if matches!(part, Component::Prefix(_)) {
            continue;
        }
        #[cfg(target_os = "macos")]
        if matches!(dir.to_str(), Some("/tmp" | "/var")) {
            dir = dir.canonicalize().ok()?;
            continue;
        }
        match fs::symlink_metadata(&dir) {
            Ok(m) if m.is_dir() => {}
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                trusted(dir.parent()?)?;
                if let Err(e) = workspace::private().create(&dir)
                    && e.kind() != io::ErrorKind::AlreadyExists
                {
                    return None;
                }
                trusted(&dir)?;
            }
            _ => return None,
        }
        // A checkout must not be able to supply its own trusted successes.
        if dir.join(".git").exists() || dir.join("Cargo.toml").exists() {
            return None;
        }
    }
    trusted(&dir)?;
    Some(dir)
}

fn hex(bytes: [u8; 32]) -> String {
    use std::fmt::Write;
    let mut s = String::with_capacity(64);
    for b in bytes {
        write!(s, "{b:02x}").expect("writing to a string");
    }
    s
}

pub(super) fn path(dir: &Path, hash: [u8; 32]) -> PathBuf {
    dir.join(format!("{}.json", hex(hash)))
}

fn checksum(key: &str, data: &Value) -> io::Result<String> {
    let mut digest = Key::new();
    digest
        .add("verificable-result-v1")
        .add(key)
        .add(serde_json::to_vec(data)?);
    Ok(hex(digest.finish()))
}

pub(super) fn read(path: &Path) -> Option<Value> {
    let meta = fs::symlink_metadata(path).ok()?;
    if !meta.is_file() || !owned(&meta) || meta.len() > LIMIT {
        return None;
    }
    let mut bytes = Vec::with_capacity(meta.len() as usize);
    File::open(path)
        .ok()?
        .take(LIMIT + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 != meta.len() {
        return None;
    }
    let record: Record = serde_json::from_slice(&bytes).ok()?;
    if record.schema != 1
        || record.key != path.file_stem()?.to_str()?
        || record.checksum != checksum(&record.key, &record.result).ok()?
        || serde_json::to_vec(&record).ok()? != bytes
    {
        return None;
    }
    Some(record.result)
}

pub(super) fn invalidate(path: &Path) -> bool {
    match fs::symlink_metadata(path) {
        Ok(m) => m.is_file() && owned(&m) && fs::remove_file(path).is_ok(),
        Err(e) => e.kind() == io::ErrorKind::NotFound,
    }
}

pub(super) fn write(path: &Path, data: &Value) -> io::Result<()> {
    let Some(dir) = path.parent() else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    trusted(dir).ok_or(io::ErrorKind::PermissionDenied)?;
    if let Ok(m) = fs::symlink_metadata(path)
        && (!m.is_file() || !owned(&m))
    {
        return Err(io::ErrorKind::PermissionDenied.into());
    }
    let key = path
        .file_stem()
        .and_then(|k| k.to_str())
        .ok_or(io::ErrorKind::InvalidInput)?;
    let bytes = serde_json::to_vec(&Record {
        schema: 1,
        key: key.to_owned(),
        result: data.clone(),
        checksum: checksum(key, data)?,
    })?;
    if bytes.len() as u64 > LIMIT {
        return Err(io::ErrorKind::InvalidData.into());
    }
    let mut tmp = NamedTempFile::new_in(dir)?;
    tmp.write_all(&bytes)?;
    tmp.flush()?;
    // Close the writer before publishing. On Windows even a short-lived
    // reader can block replacement with ACCESS_DENIED or SHARING_VIOLATION.
    let mut pending = tmp.into_temp_path();
    let mut delays = [1, 2, 4, 8, 16, 32].into_iter();
    while let Err(failure) = pending.persist(path) {
        if cfg!(windows)
            && matches!(failure.error.raw_os_error(), Some(5 | 32))
            && let Some(ms) = delays.next()
        {
            pending = failure.path;
            std::thread::sleep(std::time::Duration::from_millis(ms));
        } else {
            return Err(failure.error);
        }
    }
    Ok(())
}
