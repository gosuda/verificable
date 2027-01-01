//! Cargo settings that apply to a workspace from the directories above it.
//!
//! Cargo always reads them, whatever CARGO_HOME is. The workspace's own file
//! and the fixed environment of each command replace some settings. Stop at
//! any other, because it could change the extracted model.
use crate::{Error, workspace::canonical};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use toml::{Table, Value};

/// Refuse settings above `root`, except for harmless ones in the user's own
/// Cargo home. That directory is above the workspace if a shared temporary
/// directory made Verificable use the user's cache directory.
pub(crate) fn check_parents(root: &Path, cargo_home: Option<&Path>) -> Result<(), Error> {
    let cargo_home = cargo_home.filter(|p| p.is_absolute());
    for dir in root.ancestors().skip(1) {
        for name in [
            ".cargo/config",
            ".cargo/config.toml",
            "rust-toolchain",
            "rust-toolchain.toml",
        ] {
            // With the separators of this system, as in every other path.
            let path: PathBuf = dir.join(name).components().collect();
            match fs::symlink_metadata(&path) {
                Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
                Err(err) => return Err(err.into()),
                Ok(_) => {}
            }
            let own = name.starts_with(".cargo/")
                && cargo_home.is_some_and(|home| {
                    path.parent() == Some(home) || canonical(home).ok().as_deref() == path.parent()
                });
            if !own {
                return Err(Error::Evidence(format!(
                    "unexpected Rust workspace configuration at {}. Choose a clean TMPDIR or --keep path outside this tree",
                    path.display()
                )));
            }
            let text = fs::read_to_string(&path)?;
            // The parser's message can quote a line with a credential.
            let config = text
                .parse::<Table>()
                .map_err(|_| Error::Evidence(format!("{} is not valid TOML", path.display())))?;
            if let Some(setting) = effective(&config) {
                return Err(Error::Evidence(format!(
                    "{} sets `{setting}`, which Cargo also applies to a workspace in {}. Remove \
                     this setting, or choose a TMPDIR or --keep path that only you can write to \
                     outside {}",
                    path.display(),
                    root.display(),
                    dir.display()
                )));
            }
        }
    }
    Ok(())
}

// Return the first setting that could still have an effect. A section that a
// later Cargo adds counts as one.
fn effective(config: &Table) -> Option<String> {
    let inner = |section: &str, value: &Value, known: &[&str]| -> Option<String> {
        let Some(table) = value.as_table() else {
            return Some(section.into());
        };
        let (key, _) = table
            .iter()
            .find(|(key, value)| value.is_table() || !known.contains(&key.as_str()))?;
        Some(format!("{section}.{key}"))
    };
    config.iter().find_map(|(section, value)| {
        match section.as_str() {
            // Downloads, messages and commands that Verificable doesn't use.
            // Dependencies come from the workspace's own source.
            "alias"
            | "cache"
            | "cargo-new"
            | "credential-alias"
            | "doc"
            | "future-incompat-report"
            | "http"
            | "install"
            | "net"
            | "registries"
            | "registry"
            | "resolver"
            | "source"
            | "term" => None,
            // Each command sets a variable for all of these but the limits
            // and the settings for documentation. A fixed RUSTC would hide
            // the toolchain from rustup, which then follows the toolchain
            // file of a dependency. So `rustc` is not on this list.
            "build" => inner(
                section,
                value,
                &[
                    "build-dir",
                    "incremental",
                    "jobs",
                    "rustc-workspace-wrapper",
                    "rustc-wrapper",
                    "rustdoc",
                    "rustdocflags",
                    "rustflags",
                    "target-dir",
                ],
            ),
            // A table replaces the build script of a native library.
            "target" => value.as_table()?.iter().find_map(|(name, value)| {
                let mut known = vec!["runner", "rustdocflags", "rustflags"];
                known.extend(linker().map(|_| "linker"));
                inner(&format!("target.{name}"), value, &known)
            }),
            // These change how code is generated, not what it means.
            "profile" => value.as_table()?.iter().find_map(|(name, value)| {
                let known = [
                    "codegen-units",
                    "debug",
                    "incremental",
                    "lto",
                    "rpath",
                    "split-debuginfo",
                    "strip",
                ];
                inner(&format!("profile.{name}"), value, &known)
            }),
            _ => Some(section.clone()),
        }
    })
}

/// Override Cargo's linker settings for the host. On macOS, GCC on PATH
/// can omit compact unwind information and make Rust abort before it
/// can catch a panic.
pub(crate) fn linker() -> Option<(&'static str, &'static str)> {
    use std::env::consts::{ARCH, OS};
    linker_for(OS, ARCH, cfg!(target_env = "gnu"))
}

fn linker_for(os: &str, arch: &str, gnu: bool) -> Option<(&'static str, &'static str)> {
    match (os, arch, gnu) {
        ("macos", "aarch64", _) => {
            Some(("CARGO_TARGET_AARCH64_APPLE_DARWIN_LINKER", "/usr/bin/cc"))
        }
        ("macos", "x86_64", _) => Some(("CARGO_TARGET_X86_64_APPLE_DARWIN_LINKER", "/usr/bin/cc")),
        ("linux", "aarch64", true) => Some(("CARGO_TARGET_AARCH64_UNKNOWN_LINUX_GNU_LINKER", "cc")),
        ("linux", "x86_64", true) => Some(("CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_LINKER", "cc")),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_macs_pin_the_system_linker_and_only_gnu_linux_pins_cc() {
        for arch in ["x86_64", "aarch64"] {
            let cargo = format!("CARGO_TARGET_{}", arch.to_ascii_uppercase());
            let darwin = format!("{cargo}_APPLE_DARWIN_LINKER");
            let linux = format!("{cargo}_UNKNOWN_LINUX_GNU_LINKER");
            assert_eq!(
                linker_for("macos", arch, false),
                Some((darwin.as_str(), "/usr/bin/cc"))
            );
            assert_eq!(
                linker_for("linux", arch, true),
                Some((linux.as_str(), "cc"))
            );
            assert_eq!(linker_for("linux", arch, false), None);
            assert_eq!(linker_for("windows", arch, true), None);
        }
        assert_eq!(linker_for("macos", "unknown", false), None);
    }

    #[test]
    fn a_cargo_home_above_the_workspace_may_only_have_harmless_settings() {
        // An inherited TMPDIR can sit below the developer's own settings.
        let temp = crate::Workspace::create(None).unwrap();
        let above = temp.dir().join("above");
        let (home, root) = (above.join(".cargo"), above.join("cache/workspace"));
        fs::create_dir_all(&home).unwrap();
        fs::create_dir_all(root.join(".cargo")).unwrap();
        // The workspace's own settings are not above it.
        fs::write(root.join(".cargo/config.toml"), "[env]\nA = '1'").unwrap();
        let check = |home: &Path| match check_parents(&root, Some(home)) {
            Ok(()) => String::new(),
            Err(error) => error.to_string(),
        };
        let config = home.join("config.toml");
        fs::write(&config, "[build]\nrustc-wrapper = 'sccache'").unwrap();
        assert_eq!(check(&home), "");
        // Only the user's own Cargo home gets this treatment.
        let other = check(&above.join("other"));
        let expected = format!(
            "unexpected Rust workspace configuration at {}",
            config.display()
        );
        assert!(other.contains(&expected), "{other}");
        assert!(check(Path::new(".cargo")).contains(&expected));

        fs::write(&config, "[env]\nCHARON_ARGS = 'private-value'").unwrap();
        let error = check(&home);
        assert!(
            error.contains(&format!("{} sets `env`", config.display())),
            "{error}"
        );
        for advice in ["Remove this setting", "TMPDIR", "--keep"] {
            assert!(error.contains(advice), "{error}");
        }
        fs::write(&config, "token = private-value").unwrap();
        for error in [error, check(&home)] {
            assert!(!error.contains("private-value"), "{error}");
        }
        fs::remove_file(&config).unwrap();
        assert_eq!(check(&home), "");
        for name in [
            ".cargo/config",
            ".cargo/config.toml",
            "rust-toolchain",
            "rust-toolchain.toml",
        ] {
            let path: PathBuf = above.join(name).components().collect();
            fs::write(&path, "[env]\nA = '1'").unwrap();
            let reason = match name.starts_with(".cargo") {
                true => format!("{} sets `env`", path.display()),
                false => format!("configuration at {}", path.display()),
            };
            let (own, other) = (check(&home), check(&above.join("other")));
            assert!(own.contains(&reason), "{name}: {own}");
            let reason = format!("configuration at {}", path.display());
            assert!(other.contains(&reason), "{name}: {other}");
            fs::remove_file(path).unwrap();
        }
    }

    #[test]
    fn only_settings_without_an_effect_may_apply_from_above() {
        let effective = |text: &str| super::effective(&text.parse().unwrap());
        for harmless in [
            "",
            "[build]\nrustc-wrapper = 'sccache'\njobs = 4\nrustflags = ['-Ctarget-cpu=native']",
            "[target.x86_64-unknown-linux-gnu]\nrustflags = ['-Clink-arg=-fuse-ld=mold']",
            "[target.'cfg(all())']\nrunner = 'wine'",
            "[source.crates-io]\nreplace-with = 'mirror'\n[source.mirror]\nregistry = 'sparse+https://m/'",
            "[registries.private]\nindex = 'sparse+https://p/'\n[http]\nproxy = 'p'\n[net]\noffline = true",
            "[profile.dev]\ndebug = 0\n[alias]\nhax = 'version'\n[term]\nquiet = true",
        ] {
            assert_eq!(effective(harmless), None, "{harmless}");
        }
        assert_eq!(
            effective("[target.'cfg(all())']\nlinker = 'clang'").is_none(),
            linker().is_some()
        );
        for (text, setting) in [
            ("[env]\nCHARON_ARGS = '{}'", "env"),
            ("paths = ['/copy']", "paths"),
            ("[patch.crates-io]\nsyn = { path = '/copy' }", "patch"),
            ("include = 'other.toml'", "include"),
            ("[unstable]\nbuild-std = ['core']", "unstable"),
            ("build = 1", "build"),
            ("[build]\ntarget = 'wasm32-unknown-unknown'", "build.target"),
            ("[build]\nrustc = '/other/rustc'", "build.rustc"),
            (
                "[target.aarch64-apple-darwin.z]\nrustc-cfg = ['x']",
                "target.aarch64-apple-darwin.z",
            ),
            (
                "[target.'cfg(unix)']\nrunner = 'wine'\nlater = 1",
                "target.cfg(unix).later",
            ),
            (
                "[profile.dev]\ndebug-assertions = false",
                "profile.dev.debug-assertions",
            ),
            (
                "[profile.dev.package.subject]\noverflow-checks = false",
                "profile.dev.package",
            ),
        ] {
            assert_eq!(effective(text).as_deref(), Some(setting), "{text}");
        }
    }
}
