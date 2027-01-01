//! Disposable copies for trusted local projects. Build scripts, tools and
//! tests still run with the user's permissions.
mod copy;
#[cfg(unix)]
mod guard;
pub(crate) mod process;
#[cfg(test)]
mod tests;
mod toolchain;

use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, Mutex, OnceLock},
    time::{Duration, Instant, SystemTime},
};
use tempfile::TempDir;

pub(crate) struct Sandbox {
    pristine: PathBuf,
    storage: Arc<Storage>,
}

struct Storage {
    dir: TempDir,
    #[cfg(unix)]
    guard: guard::Scratch,
    last_run: Mutex<Option<SystemTime>>,
    cargo: OnceLock<Option<toolchain::Official>>,
}

impl Storage {
    fn new(dir: TempDir) -> io::Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            guard: guard::Scratch::start(dir.path())?,
            dir,
            last_run: Mutex::new(None),
            cargo: OnceLock::new(),
        })
    }
}

pub(crate) struct Work {
    dir: TempDir,
    root: PathBuf,
    inputs: Vec<PathBuf>,
    storage: Arc<Storage>,
}

#[derive(Debug, Default)]
pub(crate) struct Run {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub timed_out: bool,
    pub truncated: bool,
}

impl Sandbox {
    pub fn new(root: &Path) -> Result<Self, String> {
        let parent = verificable::Workspace::scratch_parent().map_err(|e| e.to_string())?;
        let (storage, pristine) = copy::snapshot(root, &parent)
            .map_err(|e| format!("cannot snapshot Cargo project {}: {e}", root.display()))?;
        Ok(Self {
            pristine,
            storage: Arc::new(storage),
        })
    }

    /// Read source bytes here. Never run a tool or install a mutation here.
    pub fn pristine(&self) -> &Path {
        &self.pristine
    }

    pub fn fresh(&self) -> Result<Work, String> {
        let dir = tempfile::Builder::new()
            .prefix("work-")
            .tempdir_in(self.storage.dir.path())
            .map_err(|e| format!("cannot create a test workspace: {e}"))?;
        let root = dir.path().join("project");
        let inputs = copy::tree(self.pristine(), &root)
            .map_err(|e| format!("cannot copy the project for testing: {e}"))?;
        Ok(Work {
            dir,
            root,
            inputs,
            storage: Arc::clone(&self.storage),
        })
    }
}

impl Work {
    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn scratch(&self) -> &Path {
        self.dir.path()
    }

    pub fn run(&self, command: Command, timeout: Duration) -> Result<Run, String> {
        let start = Instant::now();
        let remaining = || timeout.saturating_sub(start.elapsed());
        // Cargo can reuse a workspace binary even across different source
        // directories. Only share a cache when every copied input is newer
        // than the previous build. Equal mtimes are ambiguous on coarse clocks.
        let shared_target = self.storage.dir.path().join("target");
        let shared = self.storage.last_run.try_lock().ok().filter(|last| {
            // Never reuse a target redirected by an earlier test.
            copy::ordinary(&shared_target).is_ok_and(|meta| meta.is_dir())
                && last.is_none_or(|end| {
                    self.inputs.iter().all(|file| {
                        fs::symlink_metadata(file)
                            .is_ok_and(|m| m.is_file() && m.modified().is_ok_and(|t| t > end))
                    })
                })
        });
        let private;
        let target = if shared.is_some() {
            shared_target
        } else {
            private = tempfile::tempdir_in(self.dir.path())
                .map_err(|e| format!("cannot create a fresh Cargo target directory: {e}"))?;
            private.path().to_owned()
        };
        let program = command.get_program().to_owned();
        let result = self
            .storage
            .select_cargo(command, remaining)
            .and_then(|mut command| {
                configure(&mut command, self.root(), self.scratch(), &target)?;
                process::in_copy(command, remaining(), &self.storage)
            });
        if let Some(mut end) = shared {
            *end = Some(SystemTime::now());
        }
        match result {
            Err(e) if e.kind() == io::ErrorKind::TimedOut => Ok(Run {
                timed_out: true,
                ..Run::default()
            }),
            Err(e) => Err(format!(
                "cannot run {} in the test copy: {e}",
                program.display()
            )),
            Ok(run) => Ok(run),
        }
    }
}

fn configure(command: &mut Command, root: &Path, scratch: &Path, target: &Path) -> io::Result<()> {
    verificable::Workspace::campaign_environment(command)?;
    command
        .current_dir(root)
        .env("PWD", root)
        .env("CARGO_TARGET_DIR", target)
        .env("CARGO_BUILD_TARGET_DIR", target)
        .env("CARGO_BUILD_BUILD_DIR", target)
        // The original and altered trials each need independent evidence.
        .env("VERIFICABLE_INCREMENTAL", "off")
        .env("VERIFICABLE_CHECK_ACTIVE", "1")
        .env_remove("VERIFICABLE_INCREMENTAL_DIR")
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_INCREMENTAL", "0")
        .env("CARGO_TERM_COLOR", "never")
        .env("CARGO_FORK_AUTO_UPDATE", "0")
        .env("CARGO_SHARED_DEPS", "0")
        .env("CARGO_SHARE_WORKSPACE_UNITS", "0")
        .env("RUSTUP_AUTO_INSTALL", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .env_remove("GIT_DIR")
        .env_remove("GIT_WORK_TREE");
    for key in ["TMPDIR", "TMP", "TEMP"] {
        command.env(key, scratch);
    }
    Ok(())
}
