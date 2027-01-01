//! Extra inputs for trusted Cargo tests and their explicitly selected wrappers.
//! Only the caller can opt a name in. Reading the name from project source
//! would let a dependency expand the set of inherited variables.
use super::Key;
use crate::Workspace;
use std::{collections::BTreeSet, env, ffi::OsString, io, process::Command};

const LIST: &str = "VERIFICABLE_TEST_ENV";

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "VERIFICABLE_TEST_ENV expects comma-separated test input names. Cargo, Rust and Verificable settings are reserved",
    )
}

fn names(list: &str) -> io::Result<BTreeSet<&str>> {
    let mut names = BTreeSet::new();
    if list.is_empty() {
        return Ok(names);
    }
    for name in list.split(',').map(str::trim) {
        let valid = matches!(
            name.as_bytes().first(),
            Some(b'a'..=b'z' | b'A'..=b'Z' | b'_')
        ) && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_');
        let upper = name.to_ascii_uppercase();
        if !valid
            || matches!(
                upper.as_str(),
                "CARGO" | "PATH" | "HOME" | "TMPDIR" | "TMP" | "TEMP"
            )
            || ["CARGO_", "RUST", "VERIFICABLE_", "GIT_", "LD_", "DYLD_"]
                .iter()
                .any(|prefix| upper.starts_with(prefix))
        {
            return Err(invalid());
        }
        names.insert(name);
    }
    Ok(names)
}

fn inputs() -> io::Result<Vec<(String, Option<OsString>)>> {
    let list = env::var_os(LIST).unwrap_or_default();
    Ok(names(list.to_str().ok_or_else(invalid)?)?
        .into_iter()
        .map(|name| (name.to_owned(), env::var_os(name)))
        .collect())
}

pub(super) fn fingerprint(key: &mut Key) -> io::Result<()> {
    let inputs = inputs()?;
    key.add("test-environment-v1")
        .add((inputs.len() as u64).to_le_bytes());
    for (name, value) in inputs {
        key.add(name).add([u8::from(value.is_some())]);
        if let Some(value) = value {
            key.add(value.as_encoded_bytes());
        }
    }
    Ok(())
}

impl Workspace {
    /// Preserve the tool selection and fault journal installed on a command.
    /// Apply fixed output directories and offline requirements afterwards.
    #[doc(hidden)]
    pub fn campaign_environment(command: &mut Command) -> io::Result<()> {
        Self::check_project_home()?;
        let edits: Vec<_> = command
            .get_envs()
            .map(|(key, value)| (key.to_owned(), value.map(OsString::from)))
            .collect();
        Self::project_environment(command);
        // A registered proof test runs a nested verifier from the same
        // installation even when the CI job supplies a private elan home.
        for name in ["ELAN_HOME", "LEAN_NUM_THREADS"] {
            if let Some(value) = env::var_os(name) {
                command.env(name, value);
            }
        }
        for (key, value) in inputs()? {
            if let Some(value) = value {
                command.env(key, value);
            }
        }
        for (key, value) in edits {
            match value {
                Some(value) => command.env(key, value),
                None => command.env_remove(key),
            };
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn caller_selects_input_names_without_build_overrides_or_assignments() {
        assert!(names("").unwrap().is_empty());
        assert_eq!(
            names(" BETA,ALPHA,BETA ").unwrap(),
            BTreeSet::from(["ALPHA", "BETA"])
        );
        for bad in [
            "A,",
            "A=B",
            "NAME TWO",
            "*",
            "7a",
            "Cargo",
            "RUSTFLAGS",
            "rustc_wrapper",
            "CARGO_REGISTRY_TOKEN",
            "Verificable_fault_capture",
            "PATH",
            "LD_PRELOAD",
        ] {
            assert!(names(bad).is_err(), "{bad}");
        }
    }
}
