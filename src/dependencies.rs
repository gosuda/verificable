//! The crates that the extracted source depends on.
//!
//! hax-lib's macros receive every contracted function, so a different copy can
//! rewrite its body. For missing archives, `cargo fetch` can use the caller's
//! registry settings and credentials. Every archive, including one from a
//! local registry, must match Cargo.lock. Later commands work offline with
//! a private Cargo home and fresh copies of the pinned crates.
use crate::{Error, process::Runner};
use flate2::read::GzDecoder;
use sha2::{Digest, Sha256};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use toml::Table;

/// The private Cargo home below the workspace.
pub(crate) const HOME: &str = "cargo-home";

// This file wins over any other, so a mirror configured above the workspace
// has no effect. The path is relative to the workspace.
const SETTINGS: &str = r#"# Written by Verificable. The crates match Cargo.lock.
[source.crates-io]
replace-with = "verificable"

[source.verificable]
directory = "cargo-home/vendor"
"#;

struct Package<'a> {
    id: String,
    checksum: &'a str,
}

/// Prepare the crates in `lock` for the later Cargo commands in `root`, using
/// the archives that the caller's Cargo home already has.
pub(crate) fn pin(
    runner: &Runner<'_>,
    root: &Path,
    lock: &str,
    cargo_home: Option<PathBuf>,
) -> Result<(), Error> {
    let lock: Table = lock
        .parse()
        .map_err(|_| Error::Evidence("invalid pinned Cargo.lock".into()))?;
    let packages = packages(&lock)?;
    let home = cargo_home.as_deref();
    let archives = match find(&packages, home)? {
        Ok(archives) => archives,
        Err(_) => {
            runner.fetch(root)?;
            find(&packages, home)?.map_err(Error::Evidence)?
        }
    };
    let vendor = root.join(HOME).join("vendor");
    fs::create_dir_all(&vendor)?;
    for (package, bytes) in packages.iter().zip(archives) {
        let mut archive = tar::Archive::new(GzDecoder::new(&bytes[..]));
        archive.set_preserve_mtime(false);
        archive.unpack(&vendor)?;
        // Cargo compares this value with Cargo.lock again.
        let record = serde_json::json!({ "files": {}, "package": package.checksum });
        fs::write(
            vendor.join(&package.id).join(".cargo-checksum.json"),
            record.to_string(),
        )?;
    }
    fs::create_dir(root.join(".cargo"))?;
    fs::write(root.join(".cargo/config.toml"), SETTINGS)?;
    Ok(())
}

// Only local packages, including the generated test harnesses, have no source.
fn packages(lock: &Table) -> Result<Vec<Package<'_>>, Error> {
    let invalid = || Error::Evidence("invalid pinned Cargo.lock".into());
    let entries = lock
        .get("package")
        .and_then(|p| p.as_array())
        .ok_or_else(invalid)?;
    let mut packages = Vec::new();
    for entry in entries {
        if entry.get("source").is_none() && entry.get("checksum").is_none() {
            continue;
        }
        let field = |key: &str| entry.get(key).and_then(|v| v.as_str()).ok_or_else(invalid);
        let id = format!("{}-{}", field("name")?, field("version")?);
        let checksum = field("checksum")?;
        if checksum.len() != 64 || !checksum.bytes().all(|c| c.is_ascii_hexdigit()) {
            return Err(invalid());
        }
        packages.push(Package { id, checksum });
    }
    Ok(packages)
}

type Found = Result<Vec<Vec<u8>>, String>;

// The checksum decides, so it doesn't matter which registry or mirror an
// archive came from. Only a missing archive warrants a download. A mismatch
// must name the changed file even if fetching would fail or replace it.
fn find(packages: &[Package<'_>], home: Option<&Path>) -> Result<Found, Error> {
    let directories = directories(home)?;
    let mut archives = Vec::new();
    let mut missing = None;
    for Package { id, checksum } in packages {
        let mut changed = None;
        let mut found = None;
        for dir in &directories {
            let path = dir.join(format!("{id}.crate"));
            match fs::read(&path) {
                Ok(bytes) if sha256(&bytes) == *checksum => {
                    found = Some(bytes);
                    break;
                }
                Ok(_) => changed = Some(path),
                Err(err) if err.kind() == io::ErrorKind::NotFound => {}
                Err(err) => return Err(err.into()),
            }
        }
        match (found, changed) {
            (Some(bytes), _) => archives.push(bytes),
            (None, Some(path)) => {
                return Err(Error::Evidence(format!(
                    "{} does not match the pinned checksum of {id}. Delete this file, so that \
                     Cargo downloads it again",
                    path.display()
                )));
            }
            (None, None) => {
                missing.get_or_insert(id);
            }
        }
    }
    if let Some(id) = missing {
        return Ok(Err(format!(
            "cannot find the archive of {id} after cargo fetch. Paths overrides and \
             vendored directory sources have no archives. Remove them from the Cargo \
             configuration. Registry mirrors and local registries are supported"
        )));
    }
    Ok(Ok(archives))
}

// Cargo keeps one directory of archives for each registry. It never copies
// the archives of a local registry there.
fn directories(home: Option<&Path>) -> io::Result<Vec<PathBuf>> {
    let Some(home) = home else {
        return Ok(vec![]);
    };
    let mut directories = Vec::new();
    match fs::read_dir(home.join("registry/cache")) {
        Ok(entries) => {
            for entry in entries {
                directories.push(entry?.path());
            }
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    directories.sort();
    for name in ["config", "config.toml"] {
        // cargo fetch reports a file that it can't read.
        let text = fs::read_to_string(home.join(name)).unwrap_or_default();
        let config = text.parse::<Table>().unwrap_or_default();
        let sources = config.get("source").and_then(|s| s.as_table());
        for (_, source) in sources.into_iter().flatten() {
            if let Some(path) = source.get("local-registry").and_then(|p| p.as_str()) {
                // Relative to the parent of the directory with the file.
                directories.push(home.parent().unwrap_or(home).join(path));
            }
        }
    }
    Ok(directories)
}

pub(crate) fn sha256(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut text = String::new();
    for byte in Sha256::digest(bytes) {
        write!(text, "{byte:02x}").expect("writing to a string");
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_an_archive_with_the_pinned_checksum_is_used() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().join("home");
        let good = sha256(b"good");
        assert_eq!(
            sha256(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        let lock = format!(
            "[[package]]\nname = 'subject'\nversion = '0.0.0'\n\
             [[package]]\nname = 'a'\nversion = '1.0.0'\nchecksum = '{good}'\n"
        );
        let lock = lock.parse().unwrap();
        let packages = packages(&lock).unwrap();
        let find = |home: &Path| find(&packages, Some(home));
        let missing = "cannot find the archive of a-1.0.0";
        assert!(find(&home).unwrap().unwrap_err().contains(missing));
        assert!(super::find(&packages, None).unwrap().is_err());

        let put = |dir: &str, bytes: &[u8]| {
            let dir = temp.path().join(dir);
            fs::create_dir_all(&dir).unwrap();
            fs::write(dir.join("a-1.0.0.crate"), bytes).unwrap();
        };
        put("home/registry/cache/first", b"changed");
        let changed = find(&home).unwrap_err().to_string();
        assert!(changed.contains("first/a-1.0.0.crate does not match") || cfg!(windows));
        // The same archive from another registry or mirror is as good.
        put("home/registry/cache/second", b"good");
        assert_eq!(find(&home).unwrap().unwrap(), [b"good"]);
        fs::remove_dir_all(home.join("registry")).unwrap();

        // Cargo reads a local registry in place.
        put("local", b"good");
        let config = "[source.crates-io]\nreplace-with = 'l'\n[source.l]\nlocal-registry = 'local'";
        fs::write(home.join("config.toml"), config).unwrap();
        assert_eq!(find(&home).unwrap().unwrap(), [b"good"]);
        put("local", b"changed");
        assert!(
            find(&home)
                .unwrap_err()
                .to_string()
                .contains("does not match")
        );
    }

    #[test]
    fn a_registry_dependency_without_a_pin_is_never_skipped() {
        for extra in ["", "checksum = 'incomplete'"] {
            let lock = format!(
                "[[package]]\nname='a'\nversion='1.0.0'\nsource='registry+https://mirror.invalid'\n{extra}"
            );
            assert!(packages(&lock.parse().unwrap()).is_err());
        }
    }
}
