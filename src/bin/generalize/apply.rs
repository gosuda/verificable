//! Validate a private copy first. Never use a failed compilation, a zero-test
//! exit or an ignored test as permission to remove a regression.
use super::{
    cargo,
    generate::{Check, Plan},
    project::Project,
};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};
use tempfile::NamedTempFile;

fn snapshot(project: &Project, plan: &Plan<'_>, scratch: &Path) -> io::Result<()> {
    let mut pending = vec![project.root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir)? {
            let entry = entry?;
            let path = entry.path();
            if path == project.build
                || path == scratch
                || (dir == project.root && entry.file_name() == "target")
                || matches!(entry.file_name().to_str(), Some(".git" | ".hg" | ".svn"))
            {
                continue;
            }
            let destination = scratch.join(path.strip_prefix(&project.root).unwrap());
            let kind = entry.file_type()?;
            if kind.is_dir() {
                fs::create_dir(destination)?;
                pending.push(path);
            } else if kind.is_file() {
                if let Some(code) = plan.changes.get(&path) {
                    fs::write(destination, code)?;
                } else {
                    fs::copy(path, destination)?;
                }
            }
        }
    }
    Ok(())
}

fn verify(dir: &Path, check: &Check<'_>) -> Result<(), String> {
    let mut command = cargo();
    let target = check.target;
    let flag = format!("--{}", target.kind);
    command
        .current_dir(dir)
        .args(["test", "--offline", "--color", "never", "--target-dir"])
        .arg(dir.join("target"))
        .args(["--package", check.package, &flag]);
    if target.kind != "lib" {
        command.arg(&target.name);
    }
    if dir.join("Cargo.lock").is_file() {
        command.arg("--locked");
    }
    let output = command
        .args([
            "--",
            "--exact",
            "--color",
            "never",
            "--format",
            "pretty",
            "--show-output",
        ])
        .args(&check.filters)
        .output()
        .map_err(|e| format!("cannot run cargo test: {e}"))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let missing = check.filters.iter().find(|name| {
        let success = format!("test {name} ... ok");
        !stdout.lines().any(|line| line == success)
    });
    let mut markers = check.generated.clone();
    for line in stdout.lines() {
        if let Some(name) = line.strip_prefix("verificable generalize passed: ")
            && let Some(index) = markers.iter().position(|expected| expected == name)
        {
            markers.swap_remove(index);
        }
    }
    if !output.status.success() || missing.is_some() || !markers.is_empty() {
        let reason = if !output.status.success() {
            output.status.to_string()
        } else {
            format!(
                "missing a passing test or property run for {}",
                missing.unwrap_or_else(|| &markers[0])
            )
        };
        return Err(format!(
            "cargo test -p {} {flag} {} failed ({reason}). No changes installed.\n{stdout}{}",
            check.package,
            target.name,
            String::from_utf8_lossy(&output.stderr)
        ));
    }
    Ok(())
}

fn unchanged(path: &Path, expected: &str) -> io::Result<()> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.is_file() || path.canonicalize()? != path || fs::read(path)? != expected.as_bytes() {
        return Err(io::Error::other(format!(
            "{} changed during generalization",
            path.display()
        )));
    }
    Ok(())
}

struct Pending<'a> {
    path: &'a Path,
    before: &'a str,
    after: &'a str,
    backup: NamedTempFile,
    replacement: NamedTempFile,
}

fn stage<'a>(path: &'a Path, before: &'a str, after: &'a str) -> io::Result<Pending<'a>> {
    unchanged(path, before)?;
    let meta = fs::symlink_metadata(path)?;
    if meta.permissions().readonly() {
        return Err(io::Error::other(format!("{} is read-only", path.display())));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.nlink() != 1 {
            return Err(io::Error::other(format!(
                "{} has another hard link",
                path.display()
            )));
        }
    }
    let copy = |contents: &str| -> io::Result<_> {
        let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(contents.as_bytes())?;
        file.as_file().set_permissions(meta.permissions())?;
        Ok(file)
    };
    Ok(Pending {
        path,
        before,
        after,
        backup: copy(before)?,
        replacement: copy(after)?,
    })
}

fn commit(pending: Vec<Pending<'_>>) -> io::Result<()> {
    let mut installed: Vec<(&Path, &str, NamedTempFile)> = Vec::new();
    for Pending {
        path,
        before,
        after,
        backup,
        replacement,
    } in pending
    {
        let result = unchanged(path, before)
            .and_then(|()| replacement.persist(path).map(|_| ()).map_err(|e| e.error));
        if let Err(error) = result {
            let mut message = format!("cannot install {}: {error}", path.display());
            for (file, written, mut backup) in installed.into_iter().rev() {
                // On Windows persist also clears FILE_ATTRIBUTE_TEMPORARY.
                // Retain the original even if restoring it fails.
                backup.disable_cleanup(true);
                let saved = backup.path().to_owned();
                if let Err(e) = unchanged(file, written)
                    .and_then(|()| backup.persist(file).map_err(|err| err.error))
                {
                    message.push_str(&format!(
                        ". Cannot restore {}: {e}. Original at {}",
                        file.display(),
                        saved.display()
                    ));
                }
            }
            return Err(io::Error::other(message));
        }
        installed.push((path, after, backup));
    }
    Ok(())
}

pub(super) fn install(project: &Project, plan: &Plan<'_>) -> Result<(), String> {
    let io_error = |error| format!("generalize: {error}");
    // A sibling keeps relative dependencies outside the workspace resolvable.
    let mut builder = tempfile::Builder::new();
    builder.prefix("verificable-generalize-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(fs::Permissions::from_mode(0o700));
    }
    let scratch = project
        .root
        .parent()
        .and_then(|dir| builder.tempdir_in(dir).ok())
        .map_or_else(|| builder.tempdir(), Ok)
        .map_err(io_error)?;
    let dir = scratch.path().canonicalize().map_err(io_error)?;
    let lock = project.root.join("Cargo.lock");
    let locked = lock.try_exists().map_err(io_error)?;
    let mut controls = project.manifests.clone();
    let workspace = project.root.join("Cargo.toml");
    controls
        .entry(workspace.clone())
        .or_insert(fs::read_to_string(&workspace).map_err(io_error)?);
    if locked {
        controls.insert(lock.clone(), fs::read_to_string(&lock).map_err(io_error)?);
    }
    snapshot(project, plan, &dir).map_err(io_error)?;
    for check in &plan.checks {
        verify(&dir, check)?;
    }
    if !locked && lock.try_exists().map_err(io_error)? {
        return Err("Cargo.lock appeared during validation. Check it and retry".into());
    }
    let files = project
        .files
        .iter()
        .map(|(path, source)| (path, &source.text));
    for (path, original) in files.chain(&controls) {
        let relative = path
            .strip_prefix(&project.root)
            .map_err(|_| "source outside workspace")?;
        let expected = plan.changes.get(path).unwrap_or(original);
        unchanged(&dir.join(relative), expected).map_err(io_error)?;
        unchanged(path, original).map_err(io_error)?;
    }
    let pending = plan
        .changes
        .iter()
        .map(|(path, updated)| stage(path, &project.files[path].text, updated))
        .collect::<io::Result<_>>()
        .map_err(io_error)?;
    commit(pending).map_err(io_error)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_edit_rolls_back_earlier_writes_and_preserves_the_edit() {
        let temporary = tempfile::tempdir().unwrap();
        let root = temporary.path().canonicalize().unwrap();
        let first = root.join("first.rs");
        let last = root.join("last.rs");
        let original = "\u{feff}// first\r\n// 보존\r\n";
        fs::write(&first, original).unwrap();
        fs::write(&last, "last").unwrap();
        let pending = vec![
            stage(&first, original, "changed first").unwrap(),
            stage(&last, "last", "changed last").unwrap(),
        ];
        fs::write(&last, "new user edit").unwrap();
        let error = commit(pending).unwrap_err().to_string();
        assert!(
            error.contains("last.rs") && error.contains("changed"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&first).unwrap(), original);
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            const FILE_ATTRIBUTE_TEMPORARY: u32 = 0x100;
            let attrs = first.metadata().unwrap().file_attributes();
            assert_eq!(attrs & FILE_ATTRIBUTE_TEMPORARY, 0);
        }
        assert_eq!(fs::read_to_string(last).unwrap(), "new user edit");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }
}
