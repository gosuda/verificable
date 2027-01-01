//! Ask Cargo about package membership, inherited editions and target paths.
//! Discovery never builds a package or resolves its dependencies.
use super::{
    super::{Edition, edition},
    dst::Suite,
    modules::Root,
};
use crate::{Error, Workspace, process::Runner, workspace::canonical};
use serde_json::Value;
use std::{
    fs::{self, File},
    path::{Path, PathBuf},
    process::Stdio,
};

fn missing() -> Error {
    Error::Evidence("cargo metadata did not describe the project".into())
}

fn packages<'a>(
    data: &'a Value,
    manifest: &Path,
    workspace: bool,
) -> Result<Vec<&'a Value>, Error> {
    let all = data["packages"].as_array().ok_or_else(missing)?;
    let here = canonical(manifest)?;
    // A workspace root can itself be a package and still explicitly
    // select other default members. Cargo already supplies the implicit
    // defaults (just the root package, or all members for a virtual root).
    let root = data["workspace_root"].as_str().ok_or_else(missing)?;
    if canonical(&Path::new(root).join("Cargo.toml"))? == here {
        return data[if workspace {
            "workspace_members"
        } else {
            "workspace_default_members"
        }]
        .as_array()
        .ok_or_else(missing)?
        .iter()
        .map(|id| all.iter().find(|p| p["id"] == *id).ok_or_else(missing))
        .collect();
    }
    if workspace {
        return Err(Error::Input(
            "run check from the Cargo workspace root".into(),
        ));
    }
    for package in all {
        let path = package["manifest_path"].as_str().ok_or_else(missing)?;
        if canonical(Path::new(path))? == here {
            return Ok(vec![package]);
        }
    }
    Err(missing())
}

pub(super) struct Project {
    pub roots: Vec<Root>,
    pub suites: Vec<Suite>,
}

/// Cargo can give an unrelated crate the name `tokio`. The isolated
/// checker must never silently substitute the registry crate for it.
fn shadows_tokio(package: &Value, target: &Value) -> bool {
    let dev = matches!(
        target["kind"][0].as_str(),
        Some("example" | "bench" | "test")
    );
    package["dependencies"]
        .as_array()
        .into_iter()
        .flatten()
        .any(|dependency| {
            let name = dependency["name"].as_str();
            let binding = dependency["rename"].as_str().or(name);
            let visible = dependency["kind"].is_null() || dev && dependency["kind"] == "dev";
            visible
                && binding == Some("tokio")
                && (name != Some("tokio")
                    || dependency["source"]
                        != "registry+https://github.com/rust-lang/crates.io-index")
        })
}

pub(super) fn roots(dir: &Path, runner: &Runner<'_>) -> Result<Project, Error> {
    discover(dir, runner, false)
}

pub(super) fn discover(dir: &Path, runner: &Runner<'_>, workspace: bool) -> Result<Project, Error> {
    let manifest = dir
        .ancestors()
        .map(|p| p.join("Cargo.toml"))
        .find(|path| path.is_file())
        .ok_or_else(|| Error::Input("no Cargo.toml in this directory or its parents".into()))?;
    let stdout = runner.dir.join("metadata.json");
    let stderr = runner.dir.join("metadata.log");
    let mut command = edition::metadata(&manifest);
    Workspace::project_environment(&mut command);
    command
        .current_dir(dir)
        .stdin(Stdio::null())
        .stdout(File::create(&stdout)?)
        .stderr(File::create(&stderr)?);
    if runner.verbose {
        eprintln!(
            "[metadata] cargo metadata --no-deps --frozen --format-version 1 --manifest-path {}",
            manifest.display()
        );
    }
    if !runner.run_command(command, "metadata", None)?.success() {
        // Cargo can quote private lines from the manifest in its errors.
        if runner.verbose {
            eprint!("{}", String::from_utf8_lossy(&fs::read(stderr)?));
        }
        return Err(Error::Input(
            "cargo metadata failed. Check Cargo.toml or use --verbose for details".into(),
        ));
    }
    let data = serde_json::from_reader(File::open(stdout)?).map_err(|_| missing())?;
    let mut roots = Vec::new();
    let mut suites = Vec::new();
    for package in packages(&data, &manifest, workspace)? {
        let year = package["edition"].as_str().ok_or_else(missing)?;
        let edition = Edition::named(year).ok_or_else(|| {
            Error::Input(format!(
                "tests support Rust 2018, 2021 and 2024. This package uses {year}"
            ))
        })?;
        if let Some(suite) = Suite::discover(package, edition)? {
            suites.push(suite);
        }
        for target in edition::test_targets(package).ok_or_else(missing)? {
            match target["kind"][0].as_str() {
                Some("lib" | "rlib" | "dylib" | "cdylib" | "staticlib" | "proc-macro" | "bin") => {}
                // Suite::discover checks the registered integration test separately.
                Some("test") => continue,
                _ => return Err(missing()),
            }
            let path = target["src_path"].as_str().ok_or_else(missing)?;
            let target_year = target["edition"].as_str().ok_or_else(missing)?;
            if target_year != year {
                return Err(Error::Input(format!(
                    "target {path} uses Rust {target_year} but its package uses {year}"
                )));
            }
            roots.push(Root {
                path: PathBuf::from(path),
                edition,
                shadows_tokio: shadows_tokio(package, target),
            });
        }
    }
    Ok(Project { roots, suites })
}
