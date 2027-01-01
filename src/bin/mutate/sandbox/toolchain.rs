//! The huacnlee fork ignores both Cargo directory overrides. Select the
//! matching toolchain before a build, without inspecting or pruning its cache.
use super::{Run, Sandbox, Storage, configure, process};
use sha2::{Digest, Sha256};
use std::{
    env,
    ffi::{OsStr, OsString},
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    process::Command,
    time::{Duration, Instant},
};
use verificable::incremental;

const FORK: &str = "huacnlee/cargo ";
const PROBE_LIMIT: usize = 16 * 1024;

pub(super) struct Official {
    cargo: PathBuf,
    path: OsString,
}

fn unavailable() -> io::Error {
    io::Error::other(
        "huacnlee/cargo ignores CARGO_TARGET_DIR. Install the official Cargo for the selected Rust toolchain",
    )
}

fn line(run: &Run) -> io::Result<&str> {
    if run.timed_out {
        return Err(io::ErrorKind::TimedOut.into());
    }
    if run.truncated || run.code != Some(0) || run.stdout.len() > PROBE_LIMIT {
        return Err(unavailable());
    }
    std::str::from_utf8(&run.stdout)
        .ok()
        .map(|s| s.trim_end_matches(['\r', '\n']))
        .filter(|s| !s.is_empty() && !s.contains(char::is_control))
        .ok_or_else(unavailable)
}

fn selected() -> OsString {
    env::var_os("CARGO").unwrap_or_else(|| "cargo".into())
}

fn cargo_name(path: &Path) -> bool {
    path.file_name().is_some_and(|name| {
        name == "cargo" || cfg!(windows) && name.eq_ignore_ascii_case("cargo.exe")
    })
}

impl Sandbox {
    /// Fault can reuse its baseline before running any tools. Mutation
    /// discovery always selects Cargo before looking up prior results.
    pub(crate) fn prepare_cargo(&self, timeout: Duration) -> io::Result<()> {
        let start = Instant::now();
        self.storage
            .official(|| timeout.saturating_sub(start.elapsed()))
            .map(drop)
    }
}

impl Storage {
    pub(super) fn select_cargo(
        &self,
        mut command: Command,
        remaining: impl Fn() -> Duration,
    ) -> io::Result<Command> {
        let direct = command.get_program() == selected();
        if !direct && command.get_program() != "cargo-mutants" {
            return Ok(command);
        }
        let Some(official) = self.official(remaining)? else {
            return Ok(command);
        };
        if direct {
            // Command has no program setter. Carry over the arguments and
            // every environment change, including removals and the per-trial
            // fault capture. Work supplies cwd and stdio.
            let mut replacement = Command::new(&official.cargo);
            replacement.args(command.get_args());
            for (key, value) in command.get_envs() {
                match value {
                    Some(value) => replacement.env(key, value),
                    None => replacement.env_remove(key),
                };
            }
            command = replacement;
        }
        // cargo-mutants does its own metadata discovery. Nested Cargo
        // invocations may use either CARGO or PATH.
        command
            .env("CARGO", &official.cargo)
            .env("PATH", &official.path);
        Ok(command)
    }

    fn official(&self, remaining: impl Fn() -> Duration) -> io::Result<Option<&Official>> {
        if let Some(cargo) = self.cargo.get() {
            return Ok(cargo.as_ref());
        }
        // A custom CARGO wrapper may not implement --version, or may
        // forward only that request. Preserve its actual test invocation.
        let program = PathBuf::from(selected());
        let conventional = if program.is_absolute() {
            cargo_name(&program) || program.canonicalize().is_ok_and(|p| cargo_name(&p))
        } else {
            // ./cargo belongs to the project copy, outside the probe directory.
            program.components().count() == 1 && cargo_name(&program)
        };
        if !conventional {
            return Ok(None);
        }
        // A probe must not modify a test copy or poison its target.
        let dir = tempfile::tempdir_in(self.dir.path())?;
        let target = dir.path().join("target");
        fs::create_dir(&target)?;
        let probe = |path: &Path| {
            let mut command = Command::new(path);
            configure(&mut command, dir.path(), dir.path(), &target)?;
            command.arg("--version");
            process::capture(command, remaining(), PROBE_LIMIT, PROBE_LIMIT, Some(self))
        };
        let version = probe(&program)?;
        if version.timed_out {
            return Err(io::ErrorKind::TimedOut.into());
        }
        // A failed version query alone is not evidence of a fork. Leave
        // the real build to report its diagnostic, even for a script called cargo.
        let banner = String::from_utf8_lossy(&version.stdout);
        let official = if banner.starts_with("cargo ") && banner.contains(FORK) {
            line(&version)?;
            let official = Official::resolve(remaining())?;
            let version = probe(&official.cargo)?;
            let version = line(&version)?;
            if version.contains(FORK)
                || version
                    .strip_prefix("cargo ")
                    .and_then(|v| v.split_whitespace().next())
                    .and_then(|v| semver::Version::parse(v).ok())
                    .is_none()
            {
                return Err(unavailable());
            }
            Some(official)
        } else {
            None
        };
        Ok(self
            .cargo
            .get_or_init(|| {
                if let Some(cargo) = &official {
                    cargo.bind_tools();
                }
                official
            })
            .as_ref())
    }
}

impl Official {
    fn resolve(timeout: Duration) -> io::Result<Self> {
        // The fork propagates +toolchain via RUSTUP_TOOLCHAIN. A plain
        // rustc earlier on PATH may belong to a different installation.
        // Query in the caller's directory to honor directory overrides.
        let rustup = env::var_os("RUSTUP_TOOLCHAIN").is_some();
        let mut query = if rustup {
            let mut cmd = Command::new("rustup");
            cmd.args(["which", "cargo"]);
            cmd
        } else {
            let mut cmd = Command::new("rustc");
            cmd.args(["--print", "sysroot"]);
            cmd
        };
        verificable::Workspace::campaign_environment(&mut query)?;
        query
            .env("RUSTUP_AUTO_INSTALL", "0")
            .current_dir(env::current_dir()?);
        let answer = process::run(query, timeout).map_err(|_| unavailable())?;
        let path = Path::new(line(&answer)?);
        let cargo = if rustup {
            path.to_owned()
        } else {
            path.join("bin")
                .join(format!("cargo{}", env::consts::EXE_SUFFIX))
        };
        let bin = cargo.parent().ok_or_else(unavailable)?;
        if !cargo.is_absolute()
            || !cargo_name(&cargo)
            || !cargo.is_file()
            || bin.file_name() != Some(OsStr::new("bin"))
            || !bin
                .join(format!("rustc{}", env::consts::EXE_SUFFIX))
                .is_file()
        {
            return Err(unavailable());
        }
        let path = env::var_os("PATH").unwrap_or_default();
        let path = env::join_paths(std::iter::once(bin.to_owned()).chain(env::split_paths(&path)))
            .map_err(|_| unavailable())?;
        Ok(Self { cargo, path })
    }

    // The regular fingerprint covers the fork and the original PATH.
    // Also bind the two executables we put ahead of them for the trials.
    fn bind_tools(&self) {
        if !incremental::active() {
            return;
        }
        // Both CARGO and the first entry on PATH change with this location,
        // even across two installations of the same executable.
        incremental::bind(self.cargo.as_os_str().as_encoded_bytes());
        let compiler = self
            .cargo
            .with_file_name(format!("rustc{}", env::consts::EXE_SUFFIX));
        for path in [&self.cargo, &compiler] {
            let Some(hash) = digest(path) else {
                incremental::bypass();
                return;
            };
            incremental::bind(&hash);
        }
    }
}

fn digest(path: &Path) -> Option<[u8; 32]> {
    let meta = path.metadata().ok()?;
    if !meta.is_file() || meta.len() > 512 << 20 {
        return None;
    }
    let mut file = File::open(path).ok()?.take(meta.len() + 1);
    let mut hash = Sha256::new();
    let mut buf = [0; 32768];
    let mut count = 0;
    loop {
        let n = file.read(&mut buf).ok()?;
        if n == 0 {
            return (count == meta.len()).then(|| hash.finalize().into());
        }
        count += n as u64;
        hash.update(&buf[..n]);
    }
}
