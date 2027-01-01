//! The Rust edition that decides what the tested code means. For example, it
//! decides how long a temporary lock guard in a condition lives.
use super::Edition;
use crate::Error;
use serde_json::Value;
use std::{collections::BTreeSet, env, path::Path, process::Command};

pub(super) fn metadata(manifest: &Path) -> Result<Command, Error> {
    crate::Workspace::check_metadata_home()?;
    let mut command = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    crate::Workspace::project_environment(&mut command);
    command
        .args(["metadata", "--no-deps", "--frozen", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(manifest);
    Ok(command)
}

// The edition of an example, benchmark or build script does not determine
// how a registered test or project check should compile the package source.
pub(super) fn test_targets(package: &Value) -> Option<impl Iterator<Item = &Value>> {
    let targets = package["targets"].as_array()?;
    Some(targets.iter().filter(|target| {
        !matches!(
            target["kind"][0].as_str(),
            Some("example" | "bench" | "custom-build")
        )
    }))
}

impl Edition {
    /// The edition with this name, such as `2021`.
    pub fn named(name: &str) -> Option<Self> {
        Self::parse(name)
    }

    /// Ask Cargo for the edition of the package in this directory. An edition
    /// that tests do not support is an error. Libraries, binaries and test
    /// targets must use the package edition.
    pub fn of_package(root: &Path) -> Result<Self, Error> {
        let output = metadata(&root.join("Cargo.toml"))?.output()?;
        let refuse = |reason: String| {
            let package = root.display();
            Err(Error::Input(format!(
                "cannot find the edition of the package in {package}: {reason}"
            )))
        };
        if !output.status.success() {
            return refuse(String::from_utf8_lossy(&output.stderr).trim().into());
        }
        let metadata: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
        // Without a dependency, these are the members of the workspace.
        let here = root.join("Cargo.toml").canonicalize()?;
        let own = |package: &&Value| {
            let path = package["manifest_path"].as_str().map(Path::new);
            path.and_then(|p| p.canonicalize().ok()).as_ref() == Some(&here)
        };
        let package = metadata["packages"]
            .as_array()
            .and_then(|p| p.iter().find(own));
        let targets = package.and_then(test_targets);
        // A target can have an edition of its own.
        let editions: BTreeSet<&str> = targets
            .into_iter()
            .flatten()
            .chain(package)
            .filter_map(|item| item["edition"].as_str())
            .collect();
        let shown = editions.iter().copied().collect::<Vec<_>>().join(" and ");
        match (Self::named(&shown), editions.len()) {
            (Some(edition), _) => Ok(edition),
            (None, 0) => refuse("cargo metadata does not show it".into()),
            (None, 1) => {
                let known: Vec<_> = Self::ALL.iter().map(|e| e.as_str()).collect();
                refuse(format!("tests support {}, not {shown}", known.join(", ")))
            }
            _ => refuse(format!("its targets use {shown}")),
        }
    }
}
