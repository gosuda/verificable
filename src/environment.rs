//! The environment of the commands that extract, build and prove.
//!
//! Cargo, rustc, hax, Lake and Lean read many variables, and a later version
//! can add more. Start from an empty environment and pass only what a normal
//! installation needs for the current command. Downloads can use network
//! settings. Only Cargo's download inherits registry tokens from the environment.
use crate::{Error, process::cargo_home, workspace::shared_cache};
use std::{env, ffi::OsStr, fs, path::Path, process::Command};
use toml::{Table, Value};

const PASSED: &[&str] = &[
    // Directories, user and language.
    "HOME",
    "LANG",
    "LC_ALL",
    "LOGNAME",
    "PATH",
    "TMPDIR",
    "USER",
    "XDG_CACHE_HOME",
    "XDG_CONFIG_HOME",
    // Aeneas compiles its Lean library to native code only if this is unset.
    // It is part of the key of the shared Lake cache.
    "CI",
    // Build parallelism and toolchain selection.
    "CARGO_BUILD_JOBS",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    // Where the C compiler and the tools find their libraries. A host that
    // sets these relies on them as much as on PATH.
    "DEVELOPER_DIR",
    "DYLD_LIBRARY_PATH",
    "LD_LIBRARY_PATH",
    "LIBRARY_PATH",
    "SDKROOT",
];

const NETWORK: &[&str] = &[
    // Proxies, certificates and the agent for a Git URL rewritten to SSH.
    "ALL_PROXY",
    "HTTPS_PROXY",
    "HTTP_PROXY",
    "NO_PROXY",
    "all_proxy",
    "https_proxy",
    "http_proxy",
    "no_proxy",
    "CURL_CA_BUNDLE",
    "GIT_SSL_CAINFO",
    "SSH_AUTH_SOCK",
    "SSL_CERT_DIR",
    "SSL_CERT_FILE",
];

// Do not forward entire Cargo sections. Even today's HTTP options include
// request tracing, and a registry can select an executable credential provider.
const FETCH: &[&str] = &[
    "CARGO_HTTP_CAINFO",
    "CARGO_HTTP_CHECK_REVOKE",
    "CARGO_HTTP_LOW_SPEED_LIMIT",
    "CARGO_HTTP_MULTIPLEXING",
    "CARGO_HTTP_PROXY",
    "CARGO_HTTP_PROXY_CAINFO",
    "CARGO_HTTP_SSL_VERSION",
    "CARGO_HTTP_TIMEOUT",
    "CARGO_HTTP_USER_AGENT",
    "CARGO_NET_GIT_FETCH_WITH_CLI",
    "CARGO_NET_OFFLINE",
    "CARGO_NET_RETRY",
    "CARGO_REGISTRIES_CRATES_IO_PROTOCOL",
    "CARGO_REGISTRY_SECRET_KEY",
    "CARGO_REGISTRY_SECRET_KEY_SUBJECT",
    "CARGO_REGISTRY_TOKEN",
    "HTTP_TIMEOUT",
];

// Compiler wrappers from Nix read their flags and libraries from these.
const PREFIXES: &[&str] = &["NIX_"];

const WINDOWS: &[&str] = &["APPDATA", "LOCALAPPDATA", "TEMP", "TMP", "USERPROFILE"];

// Both rustc invocations in a thread test need the same MSVC discovery
// paths and developer prompt as a direct build. Keep user directories out.
const WINDOWS_COMPILER: &[&str] = &[
    "ComSpec",
    "PATHEXT",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "SystemDrive",
    "SystemRoot",
    "windir",
    "INCLUDE",
    "LIB",
    "LIBPATH",
    "VCINSTALLDIR",
    "VCToolsInstallDir",
    "VCToolsVersion",
    "VSCMD_ARG_TGT_ARCH",
    "VSCMD_ARG_VCVARS_SPECTRE",
    "VSINSTALLDIR",
    "VSTEL_MSBuildProjectFullPath",
    "WindowsSDKVersion",
    "WindowsSdkDir",
];

#[derive(Clone, Copy)]
pub(crate) enum Purpose {
    Offline,
    Lean,
    Tools,
    Fetch,
    Project,
}

fn registry(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("CARGO_REGISTRIES_") else {
        return false;
    };
    ["_INDEX", "_TOKEN", "_SECRET_KEY", "_SECRET_KEY_SUBJECT"]
        .iter()
        .any(|suffix| {
            rest.strip_suffix(suffix).is_some_and(|id| {
                !id.is_empty()
                    && id
                        .bytes()
                        .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == b'_')
            })
        })
}

impl Purpose {
    fn passes(self, name: &OsStr, windows: bool) -> bool {
        let Some(name) = name.to_str() else {
            return false;
        };
        // Windows ignores case in names, and reports Path or SYSTEMROOT.
        let upper = windows.then(|| name.to_ascii_uppercase());
        let name = upper.as_deref().unwrap_or(name);
        let listed = |names: &[&str]| names.contains(&name);
        if listed(PASSED)
            || PREFIXES.iter().any(|prefix| name.starts_with(prefix))
            || windows
                && WINDOWS
                    .iter()
                    .chain(WINDOWS_COMPILER)
                    .any(|key| key.eq_ignore_ascii_case(name))
        {
            return true;
        }
        match self {
            Self::Offline => false,
            Self::Lean => matches!(name, "ELAN_HOME" | "LEAN_NUM_THREADS"),
            Self::Tools => {
                listed(NETWORK)
                    || matches!(
                        name,
                        "ELAN_HOME"
                            | "LEAN_NUM_THREADS"
                            | "RUSTUP_DIST_SERVER"
                            | "RUSTUP_UPDATE_ROOT"
                    )
            }
            Self::Fetch => {
                listed(NETWORK) || listed(FETCH) || registry(name) || name == "CARGO_HOME"
            }
            Self::Project => matches!(
                name,
                "CARGO" | "CARGO_HOME" | "CARGO_REGISTRIES_CRATES_IO_PROTOCOL"
            ),
        }
    }
}

fn compiler_keys(windows: bool) -> impl Iterator<Item = &'static str> {
    let platform = if windows {
        WINDOWS_COMPILER
    } else {
        &["SDKROOT", "DEVELOPER_DIR", "LIBRARY_PATH"]
    };
    ["PATH", "RUSTUP_TOOLCHAIN"]
        .into_iter()
        .chain(platform.iter().copied())
}

/// The thread adapter runs rustc from a private home. Resolve the original
/// rustup directory first, including the Windows USERPROFILE default.
pub(crate) fn thread_compiler(command: &mut Command) {
    for key in compiler_keys(cfg!(windows)) {
        if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    let rustup = env::var_os("RUSTUP_HOME")
        .filter(|p| !p.is_empty())
        .map(std::path::PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".rustup")));
    if let Some(home) = rustup.and_then(|p| std::path::absolute(p).ok()) {
        command.env("RUSTUP_HOME", home);
    }
}

/// Replace the inherited environment with the variables on the list.
pub(crate) fn isolate(command: &mut Command, purpose: Purpose) {
    command.env_clear();
    command.envs(env::vars_os().filter(|(name, _)| purpose.passes(name, cfg!(windows))));
    if matches!(purpose, Purpose::Project | Purpose::Fetch)
        && let Some(home) = cargo_home()
    {
        command.env("CARGO_HOME", home);
    }
    // hax and Mathlib then use the same cache as Verificable. If there is no
    // private one, the check of the extraction tools ends the run.
    match shared_cache() {
        Ok(cache) => command.env("XDG_CACHE_HOME", cache),
        Err(_) => command.env_remove("XDG_CACHE_HOME"),
    };
}

impl crate::Workspace {
    /// Filter the environment of a trusted project's offline command.
    /// Cargo still reads configuration files. Apply any explicit overrides
    /// after this call, since it clears prior environment changes too.
    #[doc(hidden)]
    pub fn project_environment(command: &mut Command) {
        isolate(command, Purpose::Project);
        command
            .env("RUSTUP_AUTO_INSTALL", "0")
            .env("CARGO_FORK_AUTO_UPDATE", "0")
            .env("CARGO_NET_OFFLINE", "true");
    }
}

/// Name the variables that `isolate` left out, for a command that failed.
/// Their values can be secret.
pub(crate) fn left_out() -> String {
    omitted(Purpose::Lean)
}

fn omitted(purpose: Purpose) -> String {
    let mut names: Vec<_> = env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| !purpose.passes(name, cfg!(windows)))
        .map(|name| name.to_string_lossy().into_owned())
        // Windows keeps the current directory of each drive in =C:.
        .filter(|name| !name.starts_with('='))
        .collect();
    if names.is_empty() {
        return String::new();
    }
    names.sort_unstable();
    format!(
        "\nVerificable did not pass these variables from your environment to the command: {}",
        names.join(", ")
    )
}

/// Add those names to the output of a failed tool.
pub(crate) fn explain(error: Error, purpose: Purpose) -> Error {
    match error {
        Error::Tool {
            stage,
            status,
            diagnostic,
        } => Error::Tool {
            stage,
            status,
            diagnostic: diagnostic + &omitted(purpose),
        },
        other => other,
    }
}

/// Remove the caller's registry credentials from the output of Cargo. They
/// can also be part of a URL.
pub(crate) fn redact(text: &str, cargo_home: Option<&Path>) -> String {
    let mut secrets: Vec<String> = env::vars_os()
        .filter_map(|(name, value)| Some((name.into_string().ok()?, value.into_string().ok()?)))
        .filter(|(name, _)| {
            let name = name.to_ascii_uppercase();
            name.starts_with("CARGO_REGISTR")
                && (name.ends_with("_TOKEN") || name.ends_with("_SECRET_KEY"))
        })
        .map(|(_, value)| value)
        .collect();
    for name in ["credentials", "credentials.toml", "config", "config.toml"] {
        let text = cargo_home.and_then(|home| fs::read_to_string(home.join(name)).ok());
        let table = text.unwrap_or_default().parse::<Table>();
        credentials(&Value::Table(table.unwrap_or_default()), &mut secrets);
    }
    let mut text = text.to_owned();
    // A short token may be a prefix of a longer one.
    secrets.sort_unstable_by_key(|secret| std::cmp::Reverse(secret.len()));
    for secret in secrets.iter().filter(|secret| !secret.is_empty()) {
        text = text.replace(secret, "[removed]");
    }
    without_userinfo(&text)
}

fn credentials(value: &Value, found: &mut Vec<String>) {
    for (key, value) in value.as_table().into_iter().flatten() {
        match value.as_str() {
            Some(secret) if key == "token" || key == "secret-key" => found.push(secret.into()),
            _ => credentials(value, found),
        }
    }
}

// Change https://user:password@host/ to https://[removed]@host/.
fn without_userinfo(text: &str) -> String {
    let mut parts = text.split("://");
    let mut result = parts.next().unwrap_or_default().to_owned();
    for part in parts {
        let end = part
            .find(|c: char| c.is_whitespace() || "/?#`'\"<>".contains(c))
            .unwrap_or(part.len());
        result += "://";
        match part[..end].rfind('@') {
            Some(at) => {
                result += "[removed]";
                result += &part[at..];
            }
            None => result += part,
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thread_compilers_keep_the_toolchain_through_both_environment_filters() {
        for windows in [false, true] {
            let keys: Vec<_> = compiler_keys(windows).collect();
            for name in &keys {
                for purpose in [Purpose::Offline, Purpose::Project] {
                    assert!(purpose.passes(OsStr::new(name), windows), "{name}");
                }
            }
            for name in ["PATH", "RUSTUP_TOOLCHAIN"] {
                assert!(keys.contains(&name), "{name}");
            }
            for name in [
                "ProgramFiles(x86)",
                "ProgramFiles",
                "SystemDrive",
                "VCINSTALLDIR",
                "LIB",
                "LIBPATH",
                "INCLUDE",
                "WindowsSdkDir",
                "WindowsSDKVersion",
            ] {
                assert_eq!(keys.contains(&name), windows, "{name}");
            }
            for name in [
                "HOME",
                "TMPDIR",
                "USERPROFILE",
                "APPDATA",
                "LOCALAPPDATA",
                "TMP",
                "TEMP",
                "CARGO_HOME",
                "CARGO_REGISTRY_TOKEN",
                "HTTPS_PROXY",
                "SSH_AUTH_SOCK",
                "RUSTFLAGS",
            ] {
                assert!(!keys.contains(&name), "{name}");
            }
        }
    }

    #[test]
    fn only_listed_names_pass() {
        let passes = |name: &str, windows| Purpose::Offline.passes(OsStr::new(name), windows);
        for name in ["PATH", "RUSTUP_HOME", "NIX_LDFLAGS"] {
            assert!(passes(name, false) && passes(name, true), "{name}");
        }
        for name in [
            "",
            "NIX",
            "PATHS",
            "RUSTC_WRAPPER",
            "LD_PRELOAD",
            "LEAN_PATH",
            "LAKE_OVERRIDE_LEAN",
            "HAX_TOOLS_MANIFEST",
            "A_LATER_SETTING",
        ] {
            assert!(!passes(name, false) && !passes(name, true), "{name}");
        }
        // Only Windows has these names, and only Windows ignores case.
        for name in ["Path", "SYSTEMROOT", "ProgramFiles(x86)", "VCINSTALLDIR"] {
            assert!(!passes(name, false) && passes(name, true), "{name}");
        }
    }

    #[test]
    fn only_downloads_receive_network_settings_and_only_fetch_receives_tokens() {
        use Purpose::*;
        for windows in [false, true] {
            for purpose in [Offline, Lean, Project, Fetch, Tools] {
                let passes = |name: &str| purpose.passes(OsStr::new(name), windows);
                for name in NETWORK {
                    assert_eq!(passes(name), matches!(purpose, Fetch | Tools), "{name}");
                }
                for name in [
                    "CARGO_REGISTRIES_TEAM_2_TOKEN",
                    "CARGO_REGISTRIES_TEAM_2_INDEX",
                    "CARGO_REGISTRIES_TEAM_2_SECRET_KEY",
                    "CARGO_REGISTRY_TOKEN",
                    "CARGO_HTTP_PROXY_CAINFO",
                    "CARGO_NET_OFFLINE",
                ] {
                    assert_eq!(passes(name), matches!(purpose, Fetch), "{name}");
                }
                assert_eq!(
                    passes("Cargo_Registries_Team_Token"),
                    windows && matches!(purpose, Fetch)
                );
                assert_eq!(passes("RUSTUP_DIST_SERVER"), matches!(purpose, Tools));
                assert_eq!(passes("ELAN_HOME"), matches!(purpose, Lean | Tools));
                assert_eq!(passes("LEAN_NUM_THREADS"), matches!(purpose, Lean | Tools));
                assert_eq!(passes("CARGO"), matches!(purpose, Project));
                assert_eq!(passes("CARGO_HOME"), matches!(purpose, Project | Fetch));
                assert_eq!(
                    passes("CARGO_REGISTRIES_CRATES_IO_PROTOCOL"),
                    matches!(purpose, Project | Fetch)
                );
                for name in [
                    "CARGO_REGISTRIES__TOKEN",
                    "CARGO_REGISTRIES_X_CREDENTIAL_PROVIDER",
                    "CARGO_REGISTRY_GLOBAL_CREDENTIAL_PROVIDERS",
                    "CARGO_REGISTRIES_X_TOKEN_EXTRA",
                    "CARGO_HTTP_DEBUG",
                    "CARGO_NET_NEW",
                    "RUSTC_WRAPPER",
                    "RUSTFLAGS",
                    "CARGO_BUILD_RUSTC",
                    "CARGO_BUILD_RUSTC_WRAPPER",
                    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
                    "PRIVATE_VALUE",
                ] {
                    assert!(!passes(name), "{name}");
                }
            }
        }
    }

    #[test]
    fn credentials_are_removed_from_the_output_of_cargo() {
        let home = tempfile::tempdir().unwrap();
        fs::write(
            home.path().join("credentials.toml"),
            "[registries.one]\ntoken = 'Bearer a1'\n[registries.two]\ntoken = 'Bearer a1b2'\n\
             [registry]\nsecret-key = 'k3.secret.x'",
        )
        .unwrap();
        let text = "error: failed to get `https://user:p@ss@mirror.invalid/index/`\n\
             Authorization: Bearer a1b2\nk3.secret.x\n\
             see https://doc.rust-lang.org/ and mail@example.invalid";
        assert_eq!(
            redact(text, Some(home.path())),
            "error: failed to get `https://[removed]@mirror.invalid/index/`\n\
             Authorization: [removed]\n[removed]\n\
             see https://doc.rust-lang.org/ and mail@example.invalid"
        );
        assert_eq!(redact("ssh://git@host", None), "ssh://[removed]@host");
    }
}
