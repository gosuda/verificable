use super::{MANIFEST, TEST};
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
const UPGRADE: &str = concat!(
    "generated tests require verificable 0.1.1 or newer. Allow ",
    env!("CARGO_PKG_VERSION"),
    " in the existing dependency, then run cargo update -p verificable --precise ",
    env!("CARGO_PKG_VERSION")
);
const TARGET: &str = "expected one enabled [[test]] named verificable at tests/verificable.rs with the default harness and no required features";

fn same_file(target: &Value, path: &Path) -> bool {
    target["src_path"]
        .as_str()
        .and_then(|p| fs::canonicalize(p).ok())
        .as_deref()
        == Some(path)
}

// --no-deps still resolves workspace inheritance and Cargo's own target paths.
// --frozen forbids both network access and lockfile updates.
fn metadata(manifest: &Path) -> Result<(Value, PathBuf), String> {
    let output = Command::new(env::var_os("CARGO").unwrap_or_else(|| "cargo".into()))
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
        && let Ok(test) = fs::canonicalize(TEST)
        && members
            .iter()
            .filter_map(|p| p["targets"].as_array())
            .flatten()
            .any(|t| same_file(t, &test))
    {
        return Err(format!("another workspace member targets {TEST}"));
    }
    Ok((package, workspace))
}

fn old_lock(package: &Value, workspace: &Path) -> Result<bool, String> {
    let lock = match fs::read_to_string(workspace.join("Cargo.lock")) {
        Ok(lock) => lock,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(format!("cannot read Cargo.lock: {e}")),
    };
    let lock = lock
        .parse::<Table>()
        .map_err(|e| format!("invalid Cargo.lock: {e}"))?;
    let packages = lock
        .get("package")
        .and_then(toml::Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let matches = |p: &toml::Value, name: &str, version: &str| {
        p.get("name").and_then(toml::Value::as_str) == Some(name)
            && p.get("version").and_then(toml::Value::as_str) == Some(version)
    };
    let old = packages.iter().any(|p| matches(p, "verificable", "0.1.0"));
    let name = package["name"].as_str().ok_or("missing package name")?;
    let version = package["version"]
        .as_str()
        .ok_or("missing package version")?;
    Ok(old
        && packages
            .iter()
            .filter(|p| matches(p, name, version) && p.get("source").is_none())
            .filter_map(|p| p.get("dependencies")?.as_array())
            .flatten()
            .filter_map(toml::Value::as_str)
            .any(|d| {
                d == "verificable" || d.split_whitespace().take(2).eq(["verificable", "0.1.0"])
            }))
}

fn check_dependency(package: &Value, workspace: &Path) -> Result<(), String> {
    let dependency = package["dependencies"]
        .as_array()
        .and_then(|deps| {
            deps.iter().find(|d| {
                d["name"] == "verificable"
                    && (d["rename"].is_null() || d["rename"] == "verificable")
                    && (d["kind"].is_null() || d["kind"] == "dev")
                    && d["target"].is_null()
                    && d["optional"] == false
                    && d["artifact"].is_null()
            })
        })
        .ok_or(ADD)?;
    let old = if let Some(path) = dependency["path"].as_str() {
        let (dep, _) = metadata(&Path::new(path).join(MANIFEST))?;
        if dep["name"] != "verificable" {
            return Err(ADD.into());
        }
        dep["version"] == "0.1.0"
    } else {
        old_lock(package, workspace)?
    };
    if old || dependency["req"] == "=0.1.0" {
        return Err(UPGRADE.into());
    }
    Ok(())
}

fn registered(package: &Value) -> Result<bool, String> {
    let root = Path::new(package["manifest_path"].as_str().ok_or(TARGET)?)
        .parent()
        .ok_or(TARGET)?;
    let expected = root.join(TEST);
    // A dangling symlink from a different target may start resolving only
    // after the test file is written. Check again during confirmation.
    let resolved = expected.canonicalize().ok();
    let mut found = false;
    for target in package["targets"].as_array().ok_or(TARGET)? {
        let name = target["name"] == "verificable";
        let src = Path::new(target["src_path"].as_str().ok_or(TARGET)?);
        let path = src == expected;
        let alias = resolved.as_ref().is_some_and(|p| same_file(target, p));
        if !name && !path && !alias {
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
            return Err(TARGET.into());
        }
        found = true;
    }
    Ok(found)
}

pub(super) fn manifest_change(original: &str) -> Result<Option<String>, String> {
    let doc = original
        .parse::<Table>()
        .map_err(|e| format!("invalid {MANIFEST}: {e}"))?;
    let package = doc
        .get("package")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| format!("run init from a package directory. {ADD}"))?;
    if !["dependencies", "dev-dependencies"]
        .iter()
        .any(|key| doc.get(*key).and_then(|d| d.get("verificable")).is_some())
    {
        return Err(ADD.into());
    }
    let (info, workspace) = metadata(Path::new(MANIFEST))?;
    check_dependency(&info, &workspace)?;
    let present = registered(&info)?;
    let tests = doc.get("test").and_then(toml::Value::as_array);
    // Cargo metadata does not expose harness=false and can omit incomplete targets.
    for test in tests.into_iter().flatten() {
        if test.get("name").and_then(toml::Value::as_str) == Some("verificable")
            && (!present || test.get("harness").and_then(toml::Value::as_bool) == Some(false))
        {
            return Err(TARGET.into());
        }
    }
    let auto = package
        .get("autotests")
        .and_then(toml::Value::as_bool)
        .unwrap_or(info["edition"] != "2015" || tests.is_none());
    if auto || present {
        return Ok(None);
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
        "{original}{separator}[[test]]{eol}name = \"verificable\"{eol}path = \"{TEST}\"{eol}"
    );
    updated
        .parse::<Table>()
        .map_err(|e| format!("cannot append [[test]]: {e}"))?;
    Ok(Some(updated))
}

pub(super) fn confirm() -> Result<(), String> {
    if !registered(&metadata(Path::new(MANIFEST))?.0)? {
        return Err(TARGET.into());
    }
    Ok(())
}
