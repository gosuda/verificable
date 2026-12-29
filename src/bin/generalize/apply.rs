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
    path::{Path, PathBuf},
};
use tempfile::NamedTempFile;

fn snapshot(project: &Project, plan: &Plan<'_>, scratch: &Path) -> io::Result<()> {
    let mut pending = vec![project.root.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if path == project.build
                || path == scratch
                || matches!(
                    entry.file_name().to_str(),
                    Some(".git" | ".hg" | ".svn" | "target")
                )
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

fn stage(path: &Path, contents: &str) -> io::Result<NamedTempFile> {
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
    let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
    file.write_all(contents.as_bytes())?;
    file.as_file().set_permissions(meta.permissions())?;
    Ok(file)
}

fn commit(project: &Project, plan: &Plan<'_>) -> io::Result<()> {
    let mut pending = Vec::new();
    for (path, new) in &plan.changes {
        let original = &project.files[path].text;
        unchanged(path, original)?;
        pending.push((path, stage(path, original)?, stage(path, new)?));
    }
    let mut installed: Vec<(&PathBuf, NamedTempFile)> = Vec::new();
    for (path, backup, new) in pending {
        let result = unchanged(path, &project.files[path].text)
            .and_then(|()| new.persist(path).map(|_| ()).map_err(|e| e.error));
        if let Err(error) = result {
            let mut message = format!("cannot install {}: {error}", path.display());
            for (file, backup) in installed.into_iter().rev() {
                if let Err(e) = unchanged(file, &plan.changes[file])
                    .and_then(|()| fs::rename(backup.path(), file))
                {
                    let saved = backup.path().to_owned();
                    let _ = backup.keep();
                    message.push_str(&format!(
                        ". Cannot restore {}: {e}. Original at {}",
                        file.display(),
                        saved.display()
                    ));
                }
            }
            return Err(io::Error::other(message));
        }
        installed.push((path, backup));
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
    snapshot(project, plan, &dir).map_err(io_error)?;
    for check in &plan.checks {
        verify(&dir, check)?;
    }
    for (path, source) in &project.files {
        let relative = path
            .strip_prefix(&project.root)
            .map_err(|_| "source outside workspace")?;
        let expected = plan.changes.get(path).unwrap_or(&source.text);
        unchanged(&dir.join(relative), expected).map_err(io_error)?;
        unchanged(path, &source.text).map_err(io_error)?;
    }
    commit(project, plan).map_err(io_error)
}
