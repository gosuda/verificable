//! Follow declared Cargo inputs without running a resolver. Inspect every
//! manifest, even for optional dependencies or inactive target sections.
use super::{Snapshot, absent, directory, ordinary, portable, read, regular, reserved};
use sha2::Digest;
use std::path::{Component, Path, PathBuf};
use toml::{Table, Value};

// Both project and inherited Cargo settings can redirect a locked
// dependency into untracked local sources.
pub(crate) fn supported(config: &Table) -> Option<()> {
    for key in ["include", "paths", "source", "patch", "alias", "unstable"] {
        if config.contains_key(key) {
            return None;
        }
    }
    Some(())
}

impl Snapshot {
    fn parse(&mut self, bytes: &[u8]) -> Option<Table> {
        self.toml_bytes = self.toml_bytes.checked_sub(bytes.len())?;
        (bytes.len() <= 256 * 1024).then_some(())?;
        std::str::from_utf8(bytes).ok()?.parse().ok()
    }

    pub(super) fn config(&mut self, bytes: &[u8]) -> Option<()> {
        supported(&self.parse(bytes)?)
    }

    fn parents(&mut self, root: &Path) -> Option<()> {
        for parent in root.ancestors().skip(1) {
            if !absent(&parent.join(".cargo/config")) || !absent(&parent.join(".cargo/config.toml"))
            {
                return None;
            }
            // A lock in a member is not necessarily the workspace lock.
            let path = parent.join("Cargo.toml");
            if !self.local_workspace && !absent(&path) {
                let bytes = read(&path, &ordinary(&path)?)?;
                if self.parse(&bytes)?.contains_key("workspace") {
                    return None;
                }
            }
        }
        Some(())
    }

    pub(super) fn manifest(&mut self, root: &Path, dir: &Path, bytes: &[u8]) -> Option<()> {
        let doc = self.parse(bytes)?;
        if dir == self.roots[0] {
            self.local_workspace = doc.contains_key("workspace");
            self.parents(dir)?;
        }
        if (root != self.roots[0] || !self.local_workspace)
            && doc.iter().any(|(k, v)| k != "workspace" && inherits(v))
        {
            return None;
        }
        if let Some(workspace) = doc.get("workspace") {
            let workspace = workspace.as_table()?;
            self.members(root, dir, workspace)?;
            if let Some(package) = workspace.get("package") {
                self.package_files(root, dir, package.as_table()?)?;
            }
            self.dependencies(dir, workspace)?;
        }
        if let Some(package) = doc.get("package") {
            let package = package.as_table()?;
            package.get("name")?.as_str()?;
            if let Some(path) = package.get("workspace") {
                (self.local(root, dir, path.as_str()?)? == root).then_some(())?;
            }
            self.package_files(root, dir, package)?;
        } else if !doc.contains_key("workspace") {
            return None;
        }
        for key in ["lib", "bin", "test", "bench", "example"] {
            if let Some(target) = doc.get(key) {
                let targets = if key == "lib" {
                    std::slice::from_ref(target)
                } else {
                    target.as_array()?
                };
                for target in targets {
                    if let Some(path) = target.as_table()?.get("path") {
                        let source = self.local(root, dir, path.as_str()?)?;
                        regular(&source)?;
                        if key == "lib" {
                            self.sources
                                .entry(root.to_owned())
                                .or_default()
                                .push(source);
                        }
                    }
                }
            }
        }
        self.dependencies(dir, &doc)?;
        if let Some(targets) = doc.get("target") {
            for target in targets.as_table()?.values() {
                self.dependencies(dir, target.as_table()?)?;
            }
        }
        if let Some(patches) = doc.get("patch") {
            for dependencies in patches.as_table()?.values() {
                self.paths(dir, dependencies)?;
            }
        }
        Some(())
    }

    fn package_files(&mut self, root: &Path, dir: &Path, package: &Table) -> Option<()> {
        for key in ["build", "license-file", "license_file", "readme"] {
            if let Some(path) = package.get(key).and_then(Value::as_str) {
                let source = self.local(root, dir, path)?;
                regular(&source)?;
                if key == "build" {
                    self.sources
                        .entry(root.to_owned())
                        .or_default()
                        .push(source);
                }
            }
        }
        Some(())
    }

    fn members(&mut self, root: &Path, dir: &Path, workspace: &Table) -> Option<()> {
        for key in ["members", "default-members"] {
            let Some(members) = workspace.get(key) else {
                continue;
            };
            for member in members.as_array()? {
                let name = member.as_str()?;
                let path = self.local(root, dir, name)?;
                let glob = name.strip_suffix('*');
                if glob.unwrap_or(name).contains(['*', '?', '[', ']']) {
                    return None;
                }
                if let Some(stem) = glob {
                    // Cargo chooses the matches. The entire literal parent
                    // must be a covered subdirectory, even for "crates/*".
                    let (_, prefix) = stem.rsplit_once(std::path::is_separator)?;
                    portable(prefix)?;
                    let parent = path.parent()?;
                    if parent == dir
                        || Path::new(name)
                            .components()
                            .any(|part| !matches!(part, Component::Normal(_) | Component::CurDir))
                        || !ordinary(parent)?.is_dir()
                    {
                        return None;
                    }
                } else {
                    regular(&path.join("Cargo.toml"))?;
                }
            }
        }
        Some(())
    }

    fn dependencies(&mut self, dir: &Path, table: &Table) -> Option<()> {
        for key in [
            "dependencies",
            "dev-dependencies",
            "build-dependencies",
            "dev_dependencies",
            "build_dependencies",
            "replace",
        ] {
            if let Some(dependencies) = table.get(key) {
                self.paths(dir, dependencies)?;
            }
        }
        Some(())
    }

    fn paths(&mut self, dir: &Path, dependencies: &Value) -> Option<()> {
        for dep in dependencies.as_table()?.values() {
            let Some(path) = dep.get("path") else {
                continue;
            };
            let path = directory(&self.resolve(dir, path.as_str()?)?)?;
            regular(&path.join("Cargo.toml"))?;
            let index = if let Some(i) = self.roots.iter().position(|root| path.starts_with(root)) {
                i
            } else {
                if self.roots.len() >= 64 || self.roots.iter().any(|root| root.starts_with(&path)) {
                    return None;
                }
                self.roots.push(path.clone());
                self.roots.len() - 1
            };
            let relative = path.strip_prefix(&self.roots[index]).ok()?;
            if reserved(relative) || index != 0 && dep.get("package").is_some() {
                return None;
            }
            // Bind the edge to its tree even when several trees have the same files.
            self.hash.update(b"P");
            self.record(index as u8, relative)?;
        }
        Some(())
    }

    pub(super) fn local(&mut self, root: &Path, dir: &Path, name: &str) -> Option<PathBuf> {
        let path = self.resolve(dir, name)?;
        (!reserved(path.strip_prefix(root).ok()?)).then_some(path)
    }

    fn resolve(&mut self, dir: &Path, name: &str) -> Option<PathBuf> {
        self.references = self.references.checked_sub(1)?;
        let path = Path::new(name);
        if name.is_empty() || name.len() > 4096 || path.components().count() > super::MAX_DEPTH {
            return None;
        }
        let mut full = if path.is_absolute() {
            PathBuf::new()
        } else {
            dir.to_owned()
        };
        let mut leading = !path.is_absolute();
        for part in path.components() {
            match part {
                Component::CurDir => continue,
                Component::ParentDir if leading && full.pop() => continue,
                Component::Normal(name) => {
                    portable(name.to_str()?)?;
                    leading = false;
                }
                Component::Prefix(_) | Component::RootDir if path.is_absolute() => {}
                _ => return None,
            }
            full.push(part);
        }
        Some(full)
    }
}

fn inherits(value: &Value) -> bool {
    match value {
        Value::Table(t) => t.contains_key("workspace") || t.values().any(inherits),
        Value::Array(a) => a.iter().any(inherits),
        _ => false,
    }
}
