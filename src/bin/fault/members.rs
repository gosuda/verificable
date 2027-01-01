//! Let Cargo resolve member globs, excludes and package names in a disposable
//! copy. An on-disk Cargo.toml alone does not make a package a workspace member.
use super::{Failure, Options, tool};
use crate::mutate::{cargo::BuildFailure, sandbox::Sandbox};
use serde::Deserialize;
use std::{collections::BTreeSet, path::PathBuf, process::Command, time::Instant};

#[derive(Deserialize)]
struct Metadata {
    workspace_root: PathBuf,
    workspace_members: BTreeSet<String>,
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    manifest_path: PathBuf,
}

pub(super) fn select(
    sandbox: &Sandbox,
    options: &Options,
    deadline: Instant,
    build: &mut Option<BuildFailure>,
) -> Result<BTreeSet<PathBuf>, Failure> {
    let work = sandbox.fresh().map_err(tool)?;
    let mut command = Command::new(std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    command.args([
        "metadata",
        "--offline",
        "--no-deps",
        "--format-version",
        "1",
    ]);
    if work.root().join("Cargo.lock").is_file() {
        command.arg("--locked");
    }
    let result = work
        .run(command, deadline.saturating_duration_since(Instant::now()))
        .map_err(|e| build_error(build, e.as_bytes()))?;
    if result.timed_out {
        return Err((124, "cargo metadata timed out".into()));
    }
    let invalid = || tool("cannot determine workspace members with cargo metadata");
    if result.code != Some(0) && !result.truncated {
        return Err(build_error(build, &result.stderr));
    }
    if result.truncated {
        return Err(invalid());
    }
    let meta: Metadata = serde_json::from_slice(&result.stdout).map_err(|_| invalid())?;
    let root = work.root().canonicalize().map_err(|_| invalid())?;
    if meta.workspace_root.canonicalize().map_err(|_| invalid())? != root {
        return Err(invalid());
    }
    let mut members = meta.workspace_members;
    let mut selected = BTreeSet::new();
    for package in meta.packages {
        if !members.remove(&package.id) {
            continue;
        }
        if options
            .package
            .as_ref()
            .is_some_and(|name| *name != package.name)
        {
            continue;
        }
        let path = package
            .manifest_path
            .canonicalize()
            .map_err(|_| invalid())?;
        let dir = path
            .strip_prefix(&root)
            .map_err(|_| invalid())?
            .parent()
            .ok_or_else(invalid)?;
        if path.file_name().is_none_or(|n| n != "Cargo.toml") || !selected.insert(dir.to_owned()) {
            return Err(invalid());
        }
    }
    if !members.is_empty() {
        return Err(invalid());
    }
    if options.package.is_some() && selected.len() != 1 {
        return Err((
            2,
            "--package requires the exact name of one workspace member".into(),
        ));
    }
    Ok(selected)
}

pub(super) fn build_error(build: &mut Option<BuildFailure>, bytes: &[u8]) -> Failure {
    let failure = BuildFailure::from_stderr(bytes);
    let reason = failure.message();
    *build = Some(failure);
    tool(reason)
}
