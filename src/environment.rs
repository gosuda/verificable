//! The environment of the commands that extract, build and prove.
//!
//! Cargo, rustc, hax, Lake and Lean read many variables, and a later version
//! can add more. Start from an empty environment and pass only what a normal
//! installation needs to find and download the pinned tools.
use std::{env, ffi::OsStr, process::Command};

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
    // Limits that cannot change a result.
    "CARGO_BUILD_JOBS",
    "LEAN_NUM_THREADS",
    // Toolchains and rustup mirrors.
    "CARGO_HOME",
    "ELAN_HOME",
    "RUSTUP_DIST_SERVER",
    "RUSTUP_HOME",
    "RUSTUP_TOOLCHAIN",
    "RUSTUP_UPDATE_ROOT",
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
    // Where the C compiler and the tools find their libraries. A host that
    // sets these relies on them as much as on PATH.
    "DEVELOPER_DIR",
    "DYLD_LIBRARY_PATH",
    "LD_LIBRARY_PATH",
    "LIBRARY_PATH",
    "SDKROOT",
];

// Compiler wrappers from Nix read their flags and libraries from these.
// Cargo needs its own network settings and credentials to download crates.
const PREFIXES: &[&str] = &[
    "NIX_",
    "CARGO_HTTP_",
    "CARGO_NET_",
    "CARGO_REGISTRIES_",
    "CARGO_REGISTRY_",
];

// System libraries, home directories and the Microsoft C compiler. Rust reads
// the variables of a developer prompt together, so pass all or none of them.
const WINDOWS: &[&str] = &[
    "APPDATA",
    "ComSpec",
    "LOCALAPPDATA",
    "PATHEXT",
    "ProgramData",
    "ProgramFiles",
    "ProgramFiles(x86)",
    "ProgramW6432",
    "SystemDrive",
    "SystemRoot",
    "TEMP",
    "TMP",
    "USERPROFILE",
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

fn passes(name: &OsStr, windows: bool) -> bool {
    let Some(name) = name.to_str() else {
        return false;
    };
    // Windows ignores case in names, and reports Path or SYSTEMROOT.
    let same = |a: &str, b: &str| a == b || windows && a.eq_ignore_ascii_case(b);
    let listed = |names: &[&str]| names.iter().any(|listed| same(listed, name));
    let starts = |prefix: &&str| {
        let start = name.get(..prefix.len());
        start.is_some_and(|start| same(prefix, start))
    };
    listed(PASSED) || windows && listed(WINDOWS) || PREFIXES.iter().any(starts)
}

/// Replace the inherited environment with the variables on the list.
pub(crate) fn isolate(command: &mut Command) {
    command.env_clear();
    command.envs(env::vars_os().filter(|(name, _)| passes(name, cfg!(windows))));
}

/// Name the variables that `isolate` left out, for a command that failed.
/// Their values can be secret.
pub(crate) fn left_out() -> String {
    let mut names: Vec<_> = env::vars_os()
        .map(|(name, _)| name)
        .filter(|name| !passes(name, cfg!(windows)))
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_listed_names_pass() {
        let passes = |name: &str, windows| super::passes(OsStr::new(name), windows);
        for name in ["PATH", "https_proxy", "RUSTUP_DIST_SERVER", "NIX_LDFLAGS"] {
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
}
