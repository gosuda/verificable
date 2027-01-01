use super::Storage;
use std::{
    ffi::OsStr,
    fs::{self, File},
    io,
    path::{Component, Path, PathBuf},
};

fn invalid(path: &Path, reason: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!("{}: {reason}", path.display()),
    )
}

pub(super) fn ordinary(path: &Path) -> io::Result<fs::Metadata> {
    let meta = fs::symlink_metadata(path)?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const REPARSE_POINT: u32 = 0x400;
        if meta.file_attributes() & REPARSE_POINT != 0 {
            return Err(invalid(path, "cannot copy a reparse point"));
        }
    }
    if meta.is_symlink() {
        return Err(invalid(path, "cannot copy a symlink"));
    }
    if !meta.is_file() && !meta.is_dir() {
        return Err(invalid(path, "expected a regular file or directory"));
    }
    Ok(meta)
}

fn portable(name: &OsStr) -> Option<&str> {
    name.to_str().filter(|s| {
        !s.contains(['\\', ':']) && !s.contains(char::is_control) && !s.ends_with([' ', '.'])
    })
}

pub(super) fn snapshot(root: &Path, temp: &Path) -> io::Result<(Storage, PathBuf)> {
    if root.as_os_str().is_empty()
        || root.components().any(|part| match part {
            Component::ParentDir => true,
            Component::Normal(name) => portable(name).is_none(),
            _ => false,
        })
    {
        return Err(invalid(
            root,
            "expected a Cargo project root without ambiguous path components",
        ));
    }
    // A trailing slash would make symlink_metadata follow a directory link.
    let root: PathBuf = std::path::absolute(root)?.components().collect();
    for parent in root.ancestors() {
        // The system temporary directories on macOS use these aliases.
        #[cfg(target_os = "macos")]
        if parent != root && matches!(parent.to_str(), Some("/var" | "/tmp")) {
            continue;
        }
        if !ordinary(parent)?.is_dir() {
            return Err(invalid(parent, "expected a directory"));
        }
    }
    let root = root.canonicalize()?;
    let manifest = root.join("Cargo.toml");
    if !ordinary(&manifest)
        .map_err(|e| invalid(&manifest, &e.to_string()))?
        .is_file()
    {
        return Err(invalid(&manifest, "expected a regular Cargo.toml"));
    }
    let canonical = temp.canonicalize()?;
    if canonical.starts_with(&root) {
        return Err(invalid(
            &canonical,
            "choose a temporary directory outside the project",
        ));
    }
    let mut builder = tempfile::Builder::new();
    builder.prefix("verificable-mutate-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    // Avoid verbatim Windows paths, which do not accept slash separators.
    #[cfg(windows)]
    let temp = std::path::absolute(temp)?;
    #[cfg(not(windows))]
    let temp = canonical;
    // Start the interruption guard before copying potentially large trees.
    let storage = Storage::new(builder.tempdir_in(temp)?)?;
    let pristine = storage.dir.path().join("pristine");
    tree(&root, &pristine)?;
    fs::create_dir(storage.dir.path().join("target"))?;
    Ok((storage, pristine))
}

fn skip(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        ".git"
            | ".hg"
            | ".svn"
            | "target"
            | ".work"
            | ".lake"
            | ".tmp"
            | ".cache"
            | "mutants.out"
            | "mutants.out.old"
            | ".ds_store"
    ) || name.ends_with('~')
        || name.ends_with(".tmp")
        || name.ends_with(".bak")
        || name.ends_with(".swp")
}

/// Make independent files with fresh modification times, including the
/// original lockfile, binary fixtures and executable build tools.
pub(super) fn tree(source: &Path, destination: &Path) -> io::Result<Vec<PathBuf>> {
    fs::create_dir(destination)?;
    let mut pending = vec![(source.to_owned(), destination.to_owned())];
    let mut inputs = Vec::new();
    while let Some((dir, copy)) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            let name = entry.file_name();
            let name = portable(&name).ok_or_else(|| invalid(&path, "unsupported file name"))?;
            let meta = ordinary(&path)?;
            if skip(name) {
                continue;
            }
            let dest = copy.join(name);
            if meta.is_dir() {
                if name == "Cargo.lock" {
                    return Err(invalid(&path, "expected a regular Cargo.lock"));
                }
                fs::create_dir(&dest)?;
                pending.push((path, dest));
                continue;
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::MetadataExt;
                if meta.nlink() != 1 {
                    return Err(invalid(&path, "cannot copy a hard-linked file"));
                }
            }
            let mut input = File::open(&path)?;
            let mut output = File::create_new(&dest)?;
            if io::copy(&mut input, &mut output)? != meta.len() {
                return Err(invalid(&path, "file changed during the copy"));
            }
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = 0o600 | (meta.permissions().mode() & 0o100);
                output.set_permissions(fs::Permissions::from_mode(mode))?;
            }
            inputs.push(dest);
        }
    }
    Ok(inputs)
}
