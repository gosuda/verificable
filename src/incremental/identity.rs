//! Bind every record to the verifier and the relevant tools. A version
//! string alone would not notice a patched executable with the same name.
use super::{Key, Method};
use crate::process;
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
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
            key.add(name).add(digest(&executable(&value)?)?);
        }
    }
    Some(())
}

fn rust_tool(key: &mut Key, tool: &str, proxy: Option<&Path>) -> Option<()> {
    let path = executable(OsStr::new(tool))?;
    let hash = digest(&path)?;
    key.add(tool).add(hash);
    // rustup installs its proxies as hard links or symlinks. Include
    // the actual compiler, even if no toolchain override is set.
    if let Some(proxy) = proxy
        && proxy.metadata().ok()?.len() == path.metadata().ok()?.len()
        && digest(proxy)? == hash
    {
        let resolved = Command::new(proxy)
            .env("RUSTUP_AUTO_INSTALL", "0")
            .args(["which", tool])
            .output()
            .ok()?;
        if !resolved.status.success() {
            return None;
        }
        let bin = Path::new(std::str::from_utf8(&resolved.stdout).ok()?.trim());
        key.add(digest(bin)?);
    }
    Some(())
}

pub(super) fn fingerprint(method: Method) -> Option<[u8; 32]> {
    let mut key = Key::new();
    key.add("verificable-incremental-v1")
        .add(env!("CARGO_PKG_VERSION"))
        .add(env::consts::ARCH)
        .add(env::consts::OS)
        .add(serde_json::to_vec(&method).ok()?)
        .add(digest(&env::current_exe().ok()?)?);
    environment(&mut key)?;
    let rustup = executable(OsStr::new("rustup"));
    for tool in ["cargo", "rustc"] {
        rust_tool(&mut key, tool, rustup.as_deref())?;
    }
    if let Some(cargo) = env::var_os("CARGO") {
        key.add(digest(&executable(&cargo)?)?);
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
            let output = Command::new(rustup.as_ref()?)
                .env("RUSTUP_AUTO_INSTALL", "0")
                .args(["which", "--toolchain", crate::project::HAX_TOOLCHAIN, tool])
                .output()
                .ok()?;
            if !output.status.success() {
                return None;
            }
            let path = Path::new(std::str::from_utf8(&output.stdout).ok()?.trim());
            key.add(digest(path)?);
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
