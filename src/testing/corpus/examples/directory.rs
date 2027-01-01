//! Inspect every existing component before creating a directory. A private
//! leaf alone cannot protect data when somebody else can replace its parent.
use super::{Error, invalid};
use crate::workspace;
use std::{
    env, fs, io,
    path::{Component, Path, PathBuf},
};

#[derive(Clone)]
pub(super) struct Directory {
    pub path: PathBuf,
    cache: Option<PathBuf>,
}

fn refused() -> Error {
    invalid("use a private, absolute examples directory outside a checkout, without links")
}

#[cfg(unix)]
fn mine(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == rustix::process::geteuid().as_raw()
}

#[cfg(unix)]
pub(super) fn private(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    mine(meta) && meta.mode() & 0o077 == 0 && (meta.is_dir() || meta.nlink() == 1)
}

#[cfg(unix)]
fn trusted(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    let user = rustix::process::geteuid().as_raw();
    [0, user].contains(&meta.uid())
        && meta.mode() & 0o002 == 0
        && (meta.mode() & 0o020 == 0 || meta.gid() == 0 || workspace::own_group(meta.gid(), user))
}

#[cfg(unix)]
fn sticky(meta: &fs::Metadata) -> bool {
    use std::os::unix::fs::MetadataExt;
    meta.uid() == 0 && meta.mode() & 0o1000 != 0
}

// The standard library cannot establish ownership of inherited ACLs.
// Only an explicit directory is eligible there.
#[cfg(not(unix))]
fn mine(_: &fs::Metadata) -> bool {
    false
}

#[cfg(not(unix))]
pub(super) fn private(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        let _ = meta;
        false
    }
}

#[cfg(not(unix))]
fn trusted(meta: &fs::Metadata) -> bool {
    private(meta)
}

#[cfg(not(unix))]
fn sticky(_: &fs::Metadata) -> bool {
    false
}

fn absolute(path: &Path) -> Result<PathBuf, Error> {
    if !path.is_absolute() || path.components().any(|p| p == Component::ParentDir) {
        return Err(refused());
    }
    // These two aliases are part of the macOS filesystem layout. Only
    // substitute their known absolute destinations, never an arbitrary link.
    #[cfg(target_os = "macos")]
    for name in ["/var", "/tmp"] {
        if let Ok(rest) = path.strip_prefix(name) {
            let base = Path::new("/private").join(&name[1..]);
            if Path::new(name).canonicalize()? != base {
                return Err(refused());
            }
            return Ok(base.join(rest));
        }
    }
    Ok(path.components().collect())
}

impl Directory {
    pub fn open(file: &Path, explicit: Option<&Path>) -> Result<Self, Error> {
        let (path, cache) = if let Some(dir) = explicit {
            (absolute(dir)?, None)
        } else {
            if !cfg!(unix) {
                return Err(refused());
            }
            let home = match env::var_os("XDG_CACHE_HOME") {
                Some(path) => PathBuf::from(path),
                None => PathBuf::from(env::var_os("HOME").ok_or_else(refused)?).join(".cache"),
            };
            let cache = absolute(&home)?;
            (cache.join("verificable/examples/v1"), Some(cache))
        };
        if file.starts_with(&path) || env::current_dir()? == path {
            return Err(refused());
        }
        let directory = Self { path, cache };
        directory.check(false)?;
        // Check the supplied components before resolving an existing directory.
        // A verbatim prefix or short name can hide an ancestor on Windows.
        #[cfg(windows)]
        if directory.path.try_exists()? {
            let resolved = workspace::canonical(&directory.path)?;
            if file.starts_with(&resolved)
                || workspace::canonical(&env::current_dir()?)? == resolved
            {
                return Err(refused());
            }
        }
        Ok(directory)
    }

    pub fn check(&self, create: bool) -> Result<(), Error> {
        let mut dir = PathBuf::new();
        let mut shared_parent = false;
        for part in self.path.components() {
            dir.push(part);
            if matches!(part, Component::Prefix(_)) {
                continue;
            }
            let meta = match fs::symlink_metadata(&dir) {
                Ok(meta) => meta,
                Err(e) if e.kind() == io::ErrorKind::NotFound && !shared_parent => {
                    if !create {
                        return Ok(());
                    }
                    if let Err(error) = workspace::private().create(&dir)
                        && error.kind() != io::ErrorKind::AlreadyExists
                    {
                        return Err(error.into());
                    }
                    fs::symlink_metadata(&dir)?
                }
                _ => return Err(refused()),
            };
            shared_parent = !trusted(&meta);
            if !meta.is_dir()
                || shared_parent && !sticky(&meta)
                || dir == self.path && !private(&meta)
                || self.cache.as_ref() == Some(&dir) && !mine(&meta)
            {
                return Err(refused());
            }
            for marker in [".git", "Cargo.toml", ".hg", ".svn"] {
                match fs::symlink_metadata(dir.join(marker)) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    _ => return Err(refused()),
                }
            }
        }
        Ok(())
    }
}
