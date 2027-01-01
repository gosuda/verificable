//! Cargo settings outside a workspace.
//!
//! Cargo reads ancestors even with a private CARGO_HOME. A pinned build
//! replaces compiler settings that can still affect a trusted project.
use crate::{Error, workspace::canonical};
use std::{
    fs, io,
    path::{Path, PathBuf},
};
use toml::{Table, Value};

fn read(path: &Path) -> Result<Table, Error> {
    let text = fs::read_to_string(path)
        .map_err(|e| Error::Evidence(format!("cannot read {}: {e}", path.display())))?;
    // The parser's message can quote a line with a credential.
    text.parse()
        .map_err(|_| Error::Evidence(format!("{} is not valid TOML", path.display())))
}

impl crate::Workspace {
    /// Check the settings that can affect Cargo metadata without compilation.
    #[doc(hidden)]
    pub fn check_metadata_home() -> io::Result<()> {
        check_project_configs(metadata_setting)
    }

    /// Check the same home that `project_environment` passes to a project build.
    #[doc(hidden)]
    pub fn check_project_home() -> io::Result<()> {
        check_project_configs(|config| {
            metadata_setting(config).or_else(|| compiler_setting(config))
        })
    }
}

// This diagnostic can appear in JSON. Never quote paths, TOML parser errors
// or user-defined names such as a target predicate or package.
fn check_project_configs(setting: fn(&Table) -> Option<&'static str>) -> io::Result<()> {
    let home = crate::process::cargo_home()
        .filter(|home| home.is_absolute())
        .ok_or_else(|| io::Error::other("Cannot resolve Cargo home. Set an absolute CARGO_HOME"))?;
    for name in ["config", "config.toml"] {
        let path = home.join(name);
        let reject = |reason: &str| {
            io::Error::other(format!(
                "$CARGO_HOME/{name} {reason}. Use a separate CARGO_HOME with the required \
                 offline dependencies and no such setting"
            ))
        };
        match fs::symlink_metadata(&path) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
            Ok(meta) if meta.is_file() || meta.is_symlink() && path.is_file() => {}
            _ => return Err(reject("is not a readable file")),
        }
        let text = fs::read_to_string(&path).map_err(|_| reject("cannot be read"))?;
        let config = text.parse().map_err(|_| reject("is not valid TOML"))?;
        if let Some(key) = setting(&config) {
            return Err(reject(&format!(
                "sets `{key}`, which can affect this Cargo command"
            )));
        }
    }
    Ok(())
}

fn metadata_setting(config: &Table) -> Option<&'static str> {
    for name in ["env", "include"] {
        if config.contains_key(name) {
            return Some(name);
        }
    }
    let build = config.get("build")?;
    if build.get("target-dir").is_some() {
        return Some("build.target-dir");
    }
    build.get("build-dir").map(|_| "build.build-dir")
}

// Trusted projects can resolve dependencies through the user's sources and
// patches. Unlike an isolated build they do not override flags and wrappers.
fn compiler_setting(config: &Table) -> Option<&'static str> {
    for name in [
        "target",
        "profile",
        "host",
        "target-applies-to-host",
        "unstable",
    ] {
        if config.contains_key(name) {
            return Some(name);
        }
    }
    let build = config.get("build")?;
    let Some(build) = build.as_table() else {
        return Some("build");
    };
    build.iter().find_map(|(key, value)| {
        Some(match key.as_str() {
            "jobs" if !value.is_table() => return None,
            "rustc" => "build.rustc",
            "rustc-wrapper" => "build.rustc-wrapper",
            "rustc-workspace-wrapper" => "build.rustc-workspace-wrapper",
            "rustflags" => "build.rustflags",
            "rustdoc" => "build.rustdoc",
            "rustdocflags" => "build.rustdocflags",
            "target" => "build.target",
            "incremental" => "build.incremental",
            _ => "build",
        })
    })
}

/// A download or a frozen DST build uses the caller's cache. Cargo reads
/// its configuration even if it is nowhere near the private workspace.
pub(crate) fn check_home(home: Option<&Path>, downloading: bool) -> Result<(), Error> {
    let Some(home) = home else {
        return Ok(());
    };
    for name in ["config", "config.toml"] {
        let path = home.join(name);
        match fs::symlink_metadata(&path) {
            Err(err) if err.kind() == io::ErrorKind::NotFound => continue,
            Err(err) => return Err(err.into()),
            Ok(_) => {}
        }
        let config = read(&path)?;
        let setting = effective(&config).or_else(|| {
            if downloading {
                download_setting(&config)
            } else {
                None
            }
        });
        if let Some(setting) = setting {
            return Err(Error::Evidence(format!(
                "{} sets `{setting}`, which can affect this Cargo command. Remove this setting \
                 or use a separate CARGO_HOME with the required archives and no such setting",
                path.display()
            )));
        }
    }
    Ok(())
}

// Do not let a download start arbitrary credential helpers or log requests.
// Built-in stores can still supply tokens for authenticated mirrors.
fn download_setting(config: &Table) -> Option<String> {
    if config
        .get("http")
        .and_then(|v| v.get("debug"))
        .is_some_and(|v| v.as_bool() != Some(false))
    {
        return Some("http.debug".into());
    }
    let builtin = |v: &Value| {
        matches!(
            v.as_str(),
            Some("cargo:token" | "cargo:libsecret" | "cargo:macos-keychain" | "cargo:wincred")
        )
    };
    if config
        .get("credential-alias")
        .and_then(Value::as_table)
        .is_some_and(|aliases| aliases.keys().any(|key| key.starts_with("cargo:")))
    {
        return Some("credential-alias".into());
    }
    let external = |registry: &Value| {
        registry.get("credential-provider").is_some_and(|provider| {
            !builtin(provider)
                && !matches!(provider.as_array().map(Vec::as_slice), Some([name]) if builtin(name))
        })
    };
    if let Some(registry) = config.get("registry") {
        if external(registry) {
            return Some("registry.credential-provider".into());
        }
        if let Some(list) = registry.get("global-credential-providers")
            && !list
                .as_array()
                .is_some_and(|providers| providers.iter().all(builtin))
        {
            return Some("registry.global-credential-providers".into());
        }
    }
    if let Some(registries) = config.get("registries").and_then(Value::as_table)
        && let Some((name, _)) = registries.iter().find(|(_, registry)| external(registry))
    {
        return Some(format!("registries.{name}.credential-provider"));
    }
    // A directory source cannot supply the archive needed for the pinned
    // digest. Follow only the active crates.io replacement, even in a cycle.
    let sources = config.get("source")?.as_table()?;
    let mut name = "crates-io";
    for _ in 0..sources.len() {
        let source = sources.get(name)?;
        if source.get("directory").is_some() {
            return Some(format!("source.{name}.directory"));
        }
        name = source.get("replace-with")?.as_str()?;
    }
    None
}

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
            let config = read(&path)?;
            // Cargo merges tables from different files. Even a private
            // source can inherit an extra replacement from an ancestor.
            let source = config.get("source").and_then(|v| v.get("verificable"));
            if let Some(setting) =
                effective(&config).or_else(|| source.map(|_| "source.verificable".into()))
            {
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
            // Proof dependencies come from the workspace's own source.
            // Check download settings separately when an archive is missing.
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
            "target" | "profile" if !value.is_table() => Some(section.clone()),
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

        fs::write(&config, "[source.verificable]\nreplace-with = 'mirror'").unwrap();
        assert!(check(&home).contains("sets `source.verificable`"));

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
            ("target = 1", "target"),
            ("profile = 1", "profile"),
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
