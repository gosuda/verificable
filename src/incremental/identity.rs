//! Bind every record to the verifier and the relevant tools. A version
//! string alone would not notice a patched executable with the same name.
use super::{Key, Method};
use crate::process;
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Seek},
    path::{Path, PathBuf},
    process::{Command, Stdio},
    time::{Duration, Instant},
};

fn executable(program: &OsStr) -> Option<PathBuf> {
    let path = Path::new(program);
    if path.is_absolute() {
        return Some(path.to_owned());
    }
    if path.components().count() != 1 {
        return None;
    }
    let mut file = program.to_owned();
    if !file
        .as_encoded_bytes()
        .ends_with(env::consts::EXE_SUFFIX.as_bytes())
    {
        file.push(env::consts::EXE_SUFFIX);
    }
    env::split_paths(&env::var_os("PATH")?)
        .map(|dir| dir.join(&file))
        .find(|bin| bin.is_file())
        .filter(|bin| bin.is_absolute())
}

fn digest(path: &Path) -> Option<[u8; 32]> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > 512 << 20 {
        return None;
    }
    let mut hash = Sha256::new();
    let mut buf = [0; 32768];
    let mut file = File::open(path).ok()?.take(meta.len() + 1);
    let mut length = 0;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        length += n as u64;
        hash.update(&buf[..n]);
    }
    (length == meta.len()).then(|| hash.finalize().into())
}

fn settings(key: &mut Key, path: &Path) -> Option<()> {
    match fs::symlink_metadata(path) {
        Ok(m) if m.is_file() => {
            let name = path.file_name()?;
            (m.len() <= 256 * 1024).then_some(())?;
            let bytes = fs::read(path).ok()?;
            if name == "config" || name == "config.toml" {
                super::snapshot::supported(&std::str::from_utf8(&bytes).ok()?.parse().ok()?)?;
            }
            key.add(name.as_encoded_bytes()).add(bytes);
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        _ => return None,
    }
    Some(())
}

fn environment(key: &mut Key) -> Option<()> {
    let mut flags: Vec<_> = env::vars_os()
        .filter(|(name, _)| {
            let Some(name) = name.to_str() else {
                return false;
            };
            matches!(
                name,
                "CI" | "RUSTUP_TOOLCHAIN"
                    | "RUSTFLAGS"
                    | "RUSTDOCFLAGS"
                    | "CARGO_ENCODED_RUSTFLAGS"
                    | "RUST_TEST_THREADS"
                    | "ELAN_TOOLCHAIN"
                    | "VERIFICABLE_CACHE_EPOCH"
                    | "SDKROOT"
                    | "DEVELOPER_DIR"
                    | "DYLD_LIBRARY_PATH"
                    | "LD_LIBRARY_PATH"
                    | "LIBRARY_PATH"
                    | "CC"
                    | "CXX"
                    | "AR"
                    | "CFLAGS"
                    | "CXXFLAGS"
                    | "LDFLAGS"
            ) || [
                "CARGO_CFG_",
                "CARGO_FEATURE_",
                "CARGO_PROFILE_",
                "CARGO_BUILD_",
                "CARGO_TARGET_",
                "NIX_",
            ]
            .iter()
            .any(|p| name.starts_with(p))
        })
        .collect();
    flags.sort_unstable();
    for (name, value) in flags {
        key.add(name.as_encoded_bytes())
            .add(value.as_encoded_bytes());
    }
    if let Some(home) = process::cargo_home() {
        for name in ["config.toml", "config"] {
            settings(key, &home.join(name))?;
        }
    }
    for here in [env::current_dir().ok()?, env::temp_dir()] {
        for dir in here.ancestors() {
            for name in [
                ".cargo/config",
                ".cargo/config.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
            ] {
                settings(key, &dir.join(name))?;
            }
        }
    }
    for name in ["RUSTC", "RUSTC_WRAPPER", "RUSTC_WORKSPACE_WRAPPER"] {
        if let Some(value) = env::var_os(name).filter(|v| !v.is_empty()) {
            key.add(name);
            program(key, &value)?;
        }
    }
    Some(())
}

// A wrapper can use argv[0] or choose a sibling executable. Equal script
// bytes at two different locations are not interchangeable.
fn program(key: &mut Key, name: &OsStr) -> Option<()> {
    let path = executable(name)?;
    key.add(name.as_encoded_bytes())
        .add(path.as_os_str().as_encoded_bytes())
        .add(digest(&path)?);
    Some(())
}

// A stalled proxy should cost a cache miss, never an unbounded wait. Keep
// the caller's current directory so rustup still resolves local overrides.
fn which(proxy: &Path, args: &[&str], deadline: Option<Instant>) -> Option<PathBuf> {
    let start = Instant::now();
    let budget = Duration::from_secs(5);
    let runner = process::Runner {
        dir: Path::new("."),
        start,
        timeout: deadline.map_or(budget, |end| {
            end.saturating_duration_since(start).min(budget)
        }),
        verbose: false,
        #[cfg(unix)]
        scratch: None,
    };
    let mut output = tempfile::tempfile().ok()?;
    let mut command = Command::new(proxy);
    crate::environment::isolate(&mut command, crate::environment::Purpose::Offline);
    command
        .env("RUSTUP_AUTO_INSTALL", "0")
        .arg("which")
        .args(args)
        .stdin(Stdio::null())
        .stdout(output.try_clone().ok()?)
        .stderr(Stdio::null());
    if !runner
        .run_command(command, "rustup which", None)
        .ok()?
        .success()
    {
        return None;
    }
    output.rewind().ok()?;
    let mut text = String::new();
    output.take(32769).read_to_string(&mut text).ok()?;
    let path = Path::new(text.trim_end_matches(['\r', '\n']));
    (text.len() <= 32768 && path.is_absolute() && !path.to_str()?.contains(char::is_control))
        .then(|| path.to_owned())
}

fn rust_tool(
    key: &mut Key,
    tool: &str,
    proxy: Option<&Path>,
    deadline: Option<Instant>,
) -> Option<()> {
    let path = executable(OsStr::new(tool))?;
    let hash = digest(&path)?;
    key.add(tool).add(hash);
    // rustup installs its proxies as hard links or symlinks. Include
    // the actual compiler, even if no toolchain override is set.
    if let Some(proxy) = proxy
        && proxy.metadata().ok()?.len() == path.metadata().ok()?.len()
        && digest(proxy)? == hash
    {
        key.add(digest(&which(proxy, &[tool], deadline)?)?);
    }
    Some(())
}

pub(super) fn fingerprint(method: Method, deadline: Option<Instant>) -> Option<[u8; 32]> {
    let mut key = Key::new();
    key.add("verificable-incremental-v1")
        .add(env!("CARGO_PKG_VERSION"))
        .add(env::consts::ARCH)
        .add(env::consts::OS)
        .add(serde_json::to_vec(&method).ok()?)
        .add(digest(&env::current_exe().ok()?)?);
    environment(&mut key)?;
    if matches!(method, Method::Mutate | Method::Fault) {
        super::trials::fingerprint(&mut key).ok()?;
        // A shared TMPDIR can select a different private directory. Include
        // settings inherited by Cargo from that location too.
        let parent = crate::Workspace::scratch_parent().ok()?;
        for dir in parent.ancestors() {
            for file in [
                ".cargo/config",
                ".cargo/config.toml",
                "rust-toolchain",
                "rust-toolchain.toml",
            ] {
                settings(&mut key, &dir.join(file))?;
            }
        }
    }
    let rustup = executable(OsStr::new("rustup"));
    for tool in ["cargo", "rustc"] {
        rust_tool(&mut key, tool, rustup.as_deref(), deadline)?;
    }
    if let Some(cargo) = env::var_os("CARGO") {
        program(&mut key, &cargo)?;
    }
    if method == Method::Lean {
        key.add(digest(&process::cargo_hax().ok()?)?);
        // The launcher alone can stay byte-identical across toolchain changes.
        let elan = env::var_os("ELAN_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| Path::new(&p).join(".elan")))?;
        let proof = elan.join("toolchains/leanprover--lean4---v4.36.0/bin");
        for tool in ["lean", "lake", "leanchecker"] {
            key.add(digest(
                &proof.join(format!("{tool}{}", env::consts::EXE_SUFFIX)),
            )?);
        }
        for tool in ["cargo", "rustc"] {
            let path = which(
                rustup.as_ref()?,
                &["--toolchain", crate::project::HAX_TOOLCHAIN, tool],
                deadline,
            )?;
            key.add(digest(&path)?);
        }
        for bin in ["lake", "lean", "rustup"] {
            key.add(digest(&executable(OsStr::new(bin))?)?);
        }
    }
    if method == Method::Mutate {
        key.add(digest(&executable(OsStr::new("cargo-mutants"))?)?);
    }
    Some(key.finish())
}

#[cfg(all(test, unix))]
#[test]
fn a_delayed_which_cannot_hold_a_check_past_its_budget() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let bin = tmp.path().join("rustup");
    fs::write(
        &bin,
        r#"#!/bin/sh
test "$1" = which && test "$RUSTUP_AUTO_INSTALL" = 0 || exit 1
if [ "$2" = slow ]; then sleep 10; fi
printf '%s\n' /absolute/tool
"#,
    )
    .unwrap();
    fs::set_permissions(&bin, fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(
        which(&bin, &["normal"], None),
        Some(PathBuf::from("/absolute/tool"))
    );
    let start = Instant::now();
    assert_eq!(
        which(&bin, &["slow"], Some(start + Duration::from_millis(100))),
        None
    );
    assert!(start.elapsed() < Duration::from_secs(4));
    assert_eq!(which(&bin, &["normal"], Some(start)), None);
}
