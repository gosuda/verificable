use super::{MANIFEST, Slot};
use semver::{Op, Version, VersionReq};
use serde_json::Value;
use std::{
    env, fs, io,
    path::{Path, PathBuf},
    process::Command,
};
use toml::Table;

const ADD: &str = concat!(
    "expected a direct, non-optional dependency named verificable in this package. Run cargo add --dev verificable@=",
    env!("CARGO_PKG_VERSION")
);
const VERSION: &str = env!("CARGO_PKG_VERSION");

impl Slot {
    fn target(&self) -> String {
        format!(
            "expected one enabled [[test]] named {} at {} with the default harness and no required features",
            self.name, self.path
        )
    }

    fn min_api(&self) -> Version {
        Version::parse(self.min_api).expect("a constant version")
    }

    fn upgrade(&self) -> String {
        format!(
            "new tests require verificable {} or newer. Allow {VERSION} in the existing dependency, then run cargo update -p verificable --precise {VERSION}",
            self.min_api
        )
    }
}

fn same_file(target: &Value, path: &Path) -> bool {
    target["src_path"]
        .as_str()
        .and_then(|p| fs::canonicalize(p).ok())
        .as_deref()
        == Some(path)
}

// --no-deps still resolves workspace inheritance and Cargo's own target paths.
// --frozen forbids both network access and lockfile updates.
fn metadata(manifest: &Path, slot: &Slot) -> Result<(Value, PathBuf), String> {
    verificable::Workspace::check_metadata_home().map_err(|e| e.to_string())?;
    let mut command = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()));
    verificable::Workspace::project_environment(&mut command);
    let output = command
        .args(["metadata", "--no-deps", "--frozen", "--format-version", "1"])
        .arg("--manifest-path")
        .arg(manifest)
        .output()
        .map_err(|e| format!("cannot run cargo metadata: {e}"))?;
    if !output.status.success() {
        return Err(format!(
            "cargo metadata failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let mut data: Value = serde_json::from_slice(&output.stdout).map_err(|e| e.to_string())?;
    let workspace = PathBuf::from(
        data["workspace_root"]
            .as_str()
            .ok_or("missing workspace root")?,
    );
    let here = fs::canonicalize(manifest).map_err(|e| e.to_string())?;
    let members = data["packages"]
        .as_array_mut()
        .ok_or("missing workspace members")?;
    let index = members
        .iter()
        .position(|p| {
            p["manifest_path"]
                .as_str()
                .and_then(|s| fs::canonicalize(s).ok())
                .as_ref()
                == Some(&here)
        })
        .ok_or("cargo metadata did not find this package")?;
    let package = members.swap_remove(index);
    if manifest == Path::new(MANIFEST)
        && let Ok(test) = fs::canonicalize(slot.path)
        && members
            .iter()
            .filter_map(|p| p["targets"].as_array())
            .flatten()
            .any(|t| same_file(t, &test))
    {
        return Err(format!("another workspace member targets {}", slot.path));
    }
    Ok((package, workspace))
}

// Check only the selected package's direct edge. Other workspace members
// and transitive dependencies can legitimately use an older release.
fn locked_version(
    package: &Value,
    workspace: &Path,
    slot: &Slot,
) -> Result<Option<Version>, String> {
    let lock = match fs::read_to_string(workspace.join("Cargo.lock")) {
        Ok(lock) => lock,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("cannot read Cargo.lock: {e}")),
    };
    let lock = lock
        .parse::<Table>()
        .map_err(|e| format!("invalid Cargo.lock: {e}"))?;
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let name = package["name"].as_str().ok_or(ADD)?;
    let version = package["version"].as_str().ok_or(ADD)?;
    let mut edges = packages
        .iter()
        .filter(|p| {
            p.get("source").is_none()
                && p.get("name").and_then(toml::Value::as_str) == Some(name)
                && p.get("version").and_then(toml::Value::as_str) == Some(version)
        })
        .filter_map(|p| p.get("dependencies")?.as_array())
        .flatten()
        .filter_map(toml::Value::as_str)
        .map(str::split_whitespace)
        .filter(|parts| parts.clone().next() == Some("verificable"));
    let Some(mut edge) = edges.next() else {
        return Ok(None);
    };
    if edges.next().is_some() {
        return Err("ambiguous verificable versions in Cargo.lock".into());
    }
    let qualified = edge.nth(1);
    let mut versions = packages
        .iter()
        .filter(|p| p.get("name").and_then(toml::Value::as_str) == Some("verificable"))
        .filter_map(|p| p.get("version")?.as_str())
        .filter(|v| qualified.is_none_or(|q| *v == q));
    let resolved = versions.next().ok_or_else(|| slot.upgrade())?;
    if versions.any(|other| other != resolved) {
        return Err(slot.upgrade());
    }
    Version::parse(resolved)
        .map(Some)
        .map_err(|_| slot.upgrade())
}

// With no resolved version, require a lower bound that guarantees the new
// registration API. Never create a lockfile or fetch a dependency during init.
fn requires_api(req: &VersionReq, min: &Version) -> bool {
    req.comparators.iter().any(|c| {
        if matches!(c.op, Op::Less | Op::LessEq) {
            return false;
        }
        let mut lower = Version::new(c.major, c.minor.unwrap_or(0), c.patch.unwrap_or(0));
        lower.pre = c.pre.clone();
        let below = Version::new(min.major, min.minor, min.patch.saturating_sub(1));
        lower >= *min || (c.op == Op::Greater && min.patch > 0 && lower == below)
    })
}

fn check_dependency(package: &Value, workspace: &Path, slot: &Slot) -> Result<bool, String> {
    let mut dependencies = package["dependencies"]
        .as_array()
        .ok_or(ADD)?
        .iter()
        .filter(|d| {
            d["name"] == "verificable"
                && (d["rename"].is_null() || d["rename"] == "verificable")
                && (d["kind"].is_null() || d["kind"] == "dev")
                && d["target"].is_null()
                && d["optional"] == false
                && d["artifact"].is_null()
        })
        .peekable();
    dependencies.peek().ok_or(ADD)?;
    let mut accounting = true;
    for dependency in dependencies {
        let req = VersionReq::parse(dependency["req"].as_str().ok_or(ADD)?)
            .map_err(|_| slot.upgrade())?;
        let resolved = if let Some(path) = dependency["path"].as_str() {
            let (dep, _) = metadata(&Path::new(path).join(MANIFEST), slot)?;
            if dep["name"] != "verificable" {
                return Err(ADD.into());
            }
            Some(Version::parse(dep["version"].as_str().ok_or(ADD)?).map_err(|_| slot.upgrade())?)
        } else {
            locked_version(package, workspace, slot)?
        };
        let supports = |min: &Version| match &resolved {
            Some(version) => version >= min && req.matches(version),
            None => requires_api(&req, min),
        };
        accounting &= supports(&Version::new(0, 6, 0));
        if !supports(&slot.min_api()) {
            return Err(slot.upgrade());
        }
    }
    Ok(accounting)
}

// An integration test can use its own package's library. A matching crate
// name alone is insufficient: require this project's normal Cargo layout.
fn is_verificable(package: &Value, slot: &Slot) -> bool {
    if package["name"] != "verificable"
        || package["repository"] != env!("CARGO_PKG_REPOSITORY")
        || package["version"]
            .as_str()
            .and_then(|v| Version::parse(v).ok())
            .is_none_or(|v| v < slot.min_api())
    {
        return false;
    }
    let Some(root) = package["manifest_path"]
        .as_str()
        .and_then(|p| Path::new(p).parent())
    else {
        return false;
    };
    let Ok(real_root) = root.canonicalize() else {
        return false;
    };
    let Some(targets) = package["targets"].as_array() else {
        return false;
    };
    let has = |kind: &str, name: &str, path: &str| {
        let expected = root.join(path);
        targets.iter().any(|t| {
            t["kind"][0] == kind
                && t["name"] == name
                && t["src_path"].as_str().map(Path::new) == Some(expected.as_path())
                && expected.is_file()
                && same_file(t, &real_root.join(path))
        })
    };
    has("lib", "verificable", "src/lib.rs")
        && has("bin", "cargo-verificable", "src/bin/cargo-verificable.rs")
}

fn registered(package: &Value, slot: &Slot) -> Result<bool, String> {
    let root = Path::new(
        package["manifest_path"]
            .as_str()
            .ok_or_else(|| slot.target())?,
    )
    .parent()
    .ok_or_else(|| slot.target())?;
    let expected = root.join(slot.path);
    // A dangling symlink from a different target may start resolving only
    // after the test file is written. Check again during confirmation.
    let resolved = expected.canonicalize().ok();
    let mut found = false;
    for target in package["targets"].as_array().ok_or_else(|| slot.target())? {
        let name = target["name"] == slot.name;
        let src = Path::new(target["src_path"].as_str().ok_or_else(|| slot.target())?);
        let path = src == expected;
        let alias = resolved.as_ref().is_some_and(|p| same_file(target, p));
        if !path
            && !alias
            && (!name || (target["kind"][0] == "lib" && is_verificable(package, slot)))
        {
            continue;
        }
        if found
            || !name
            || !path
            || target["kind"][0] != "test"
            || target["test"] != true
            || target["required-features"]
                .as_array()
                .is_some_and(|f| !f.is_empty())
        {
            return Err(slot.target());
        }
        found = true;
    }
    Ok(found)
}

fn parse_manifest(original: &str) -> Result<Table, String> {
    original
        .parse::<Table>()
        .map_err(|e| format!("invalid {MANIFEST}: {e}"))
}

pub(super) struct ManifestPlan {
    pub update: Option<String>,
    pub own_library: bool,
    pub accounting: bool,
}

pub(super) fn manifest_plan(original: &str, slot: &Slot) -> Result<ManifestPlan, String> {
    let doc = parse_manifest(original)?;
    let package = doc
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| format!("run init from a package directory. {ADD}"))?;
    let declared = ["dependencies", "dev-dependencies"]
        .iter()
        .any(|key| doc.get(*key).and_then(|d| d.get("verificable")).is_some());
    if !declared && package.get("name").and_then(toml::Value::as_str) != Some("verificable") {
        return Err(ADD.into());
    }
    let (info, workspace) = metadata(Path::new(MANIFEST), slot)?;
    let own_library = is_verificable(&info, slot);
    if !declared && !own_library {
        return Err(ADD.into());
    }
    // The reviewed base CLI regenerates our own registration byte for
    // byte. Its replay counts come from the library's accounting log.
    let accounting = declared && check_dependency(&info, &workspace, slot)? && !own_library;
    let present = registered(&info, slot)?;
    let tests = doc.get("test").and_then(toml::Value::as_array);
    // Cargo metadata does not expose harness=false and can omit incomplete targets.
    for test in tests.into_iter().flatten() {
        if test.get("name").and_then(toml::Value::as_str) == Some(slot.name)
            && (!present || test.get("harness").and_then(toml::Value::as_bool) == Some(false))
        {
            return Err(slot.target());
        }
    }
    let auto = package
        .get("autotests")
        .and_then(toml::Value::as_bool)
        .unwrap_or(info["edition"] != "2015" || tests.is_none());
    if auto || present {
        return Ok(ManifestPlan {
            update: None,
            own_library,
            accounting,
        });
    }
    let eol = if original.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let separator = if original.ends_with('\n') {
        eol.to_owned()
    } else {
        eol.repeat(2)
    };
    let updated = format!(
        "{original}{separator}[[test]]{eol}name = \"{}\"{eol}path = \"{}\"{eol}",
        slot.name, slot.path
    );
    updated
        .parse::<Table>()
        .map_err(|e| format!("cannot append [[test]]: {e}"))?;
    Ok(ManifestPlan {
        update: Some(updated),
        own_library,
        accounting,
    })
}

pub(super) fn confirm(slot: &Slot) -> Result<(), String> {
    if !registered(&metadata(Path::new(MANIFEST), slot)?.0, slot)? {
        return Err(slot.target());
    }
    Ok(())
}
