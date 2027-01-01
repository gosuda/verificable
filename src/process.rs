//! All child commands share one wall-clock budget, including first-use setup.
use crate::{
    Error, dependencies,
    environment::{self, Purpose},
    settings,
};
use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

// Resolve a relative CARGO_HOME before changing the child's working directory.
pub(crate) fn cargo_home() -> Option<PathBuf> {
    let home = env::var_os("CARGO_HOME")
        .filter(|p| !p.is_empty())
        .map(PathBuf::from)
        .or_else(|| env::home_dir().map(|home| home.join(".cargo")))?;
    Some(std::path::absolute(&home).unwrap_or(home))
}

// Find cargo-hax as Cargo does, but without an alias from the settings: first
// in the Cargo home, unless PATH lists that directory in a place of its own.
pub(crate) fn cargo_hax() -> io::Result<PathBuf> {
    let name = format!("cargo-hax{}", env::consts::EXE_SUFFIX);
    let path = env::var_os("PATH").unwrap_or_default();
    let mut dirs: Vec<_> = env::split_paths(&path).collect();
    if let Some(home) = cargo_home().map(|home| home.join("bin"))
        && !dirs.contains(&home)
    {
        dirs.insert(0, home);
    }
    let mut files = dirs.iter().map(|dir| dir.join(&name));
    files.find(|file| file.is_file()).ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::NotFound,
            "cargo-hax is not installed. cargo verificable doctor explains how to install it",
        )
    })
}

// Use the private Cargo home and none of the caller's settings. The caller
// first makes sure that nothing else applies from the directories above.
fn configure_extraction(command: &mut Command, root: &Path) {
    configure_build(command, root);
    command
        .env("CARGO_HOME", root.join(dependencies::HOME))
        .env("CARGO_NET_OFFLINE", "true")
        .env("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "true")
        .env("CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS", "true");
}

// Even cargo fetch can query rustc. These are the overrides that make the
// corresponding user settings harmless in settings::effective.
pub(crate) fn configure_build(command: &mut Command, root: &Path) {
    // Encoded rustflags would mask hax's own compilation flags.
    command
        .env("CARGO_TARGET_DIR", root.join("target"))
        .env("CARGO_BUILD_BUILD_DIR", root.join("target"))
        .env("RUSTFLAGS", "-Coverflow-checks=yes")
        .env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        // Charon can remove the direct wrapper variables. Its nested Cargo
        // must still ignore wrappers in an enclosing Cargo home.
        .env("CARGO_BUILD_RUSTC_WRAPPER", "")
        .env("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", "")
        .envs(settings::linker());
}

/// The caller's Miri flags could turn checks off, so none of them apply.
/// Leaked memory is not undefined behavior. Miri builds its standard library
/// in a temporary directory. Keep that one in the private directory, because
/// Cargo also reads settings above it.
fn configure_miri(command: &mut Command, private: &Path) {
    if let Some(sysroot) = env::var_os("MIRI_SYSROOT") {
        command.env("MIRI_SYSROOT", sysroot);
    }
    for name in ["TMPDIR", "TMP", "TEMP"] {
        command.env(name, private);
    }
    command.env("MIRIFLAGS", "-Zmiri-ignore-leaks");
}

/// Time since verification began, shared by all command and lock waits.
pub(crate) trait Clock {
    fn elapsed(&self) -> Duration;
    fn sleep(&self, delay: Duration);
}

impl Clock for Instant {
    fn elapsed(&self) -> Duration {
        Instant::elapsed(self)
    }

    fn sleep(&self, delay: Duration) {
        std::thread::sleep(delay);
    }
}

pub(crate) struct Runner<'a, C = Instant> {
    pub dir: &'a Path,
    pub start: C,
    pub timeout: Duration,
    pub verbose: bool,
    #[cfg(unix)]
    pub scratch: Option<ScratchGuard>,
}

trait RunningChild {
    fn poll(&mut self) -> io::Result<Option<ExitStatus>>;
    fn stop(&mut self);
    fn reap(&mut self);
}

struct Tool {
    child: Child,
    #[cfg(unix)]
    guard: GroupGuard,
}

// TempDir owns normal cleanup. If the verifier dies without running Drop,
// wait for the command guard to close its copy of the pipe as well. Anchor
// traversal at the original scratch directory and never follow cache links.
// Retained workspaces never get this watcher.
#[cfg(unix)]
pub(crate) struct ScratchGuard(Child);

#[cfg(unix)]
impl ScratchGuard {
    pub fn start(dir: &Path) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;

        const CLEANUP: &str = r#"
            while read -r unused; do :; done
            case "${1##*/}" in verificable-*) ;; *) exit 1 ;; esac
            [ ! -L "$1" ] && [ . -ef "$1" ] || exit 1
            /usr/bin/find -P . -xdev -depth -mindepth 1 -delete
            [ . -ef "$1" ] && /bin/rmdir "$1"
        "#;
        Command::new("/bin/sh")
            .env_clear()
            .current_dir(dir)
            .args(["-c", CLEANUP, "verificable-cleanup"])
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(Self)
    }

    fn hold(&self) -> io::Result<Stdio> {
        use std::os::fd::AsFd;

        let writer = self.0.stdin.as_ref().expect("piped scratch guard");
        Ok(Stdio::from(writer.as_fd().try_clone_to_owned()?))
    }
}

#[cfg(unix)]
impl Drop for ScratchGuard {
    fn drop(&mut self) {
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

// A signal to a group can miss a process that is being forked, so repeat it.
// The dead leader keeps the group's ID until we reap it. Look before each
// signal, because a host may reap every child.
#[cfg(unix)]
fn kill_group(leader: &Child) {
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

    let leader = Pid::from_child(leader);
    let look = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    for pause in [0, 5, 5] {
        std::thread::sleep(Duration::from_millis(pause));
        if waitid(WaitId::Pid(leader), look).is_err() {
            return;
        }
        let _ = kill_process_group(leader, Signal::KILL);
    }
}

// Tools run outside the terminal's foreground group. Watch the verifier's
// lifetime without installing process-wide signal handlers in library callers.
// A worker that detaches into a different group can still outlive this guard.
#[cfg(unix)]
struct GroupGuard(Child);

#[cfg(unix)]
impl GroupGuard {
    fn start(
        command: &mut Command,
        lock: Option<&File>,
        scratch: Option<&ScratchGuard>,
    ) -> io::Result<Self> {
        use std::os::unix::process::CommandExt;

        // Hold the Lake lock on stdout even if a tool closes stdin. Hold
        // the scratch pipe open on stderr until the group has been stopped.
        // On EOF from our parent, signal only the guard's private group. As in
        // kill_group, one signal is not enough. The guard ignores TERM, so it
        // leads the group until KILL stops both the guard and what is left.
        const WATCH: &str = r#"
            trap '' TERM
            read -r unused && exit
            for pause in 0.01 0.05; do
                kill -s TERM 0
                /bin/sleep "$pause"
            done
            kill -s KILL 0
        "#;
        let leader = Command::new("/bin/sh")
            .env_clear()
            .args(["-c", WATCH])
            .stdin(Stdio::piped())
            .stdout(inherited_lock(lock)?)
            .stderr(match scratch {
                Some(watcher) => watcher.hold()?,
                None => Stdio::null(),
            })
            .process_group(0)
            .spawn()?;
        command.process_group(leader.id() as i32);
        Ok(Self(leader))
    }

    fn stop(&mut self) {
        // A tool may have exited before one of its workers. Only signal the
        // group while we still own its leader, before releasing the lock.
        if matches!(self.0.try_wait(), Ok(None)) {
            kill_group(&self.0);
            let _ = self.0.kill();
        }
    }
}

#[cfg(unix)]
impl Drop for GroupGuard {
    fn drop(&mut self) {
        self.stop();
        let _ = self.0.wait();
    }
}

impl RunningChild for Tool {
    fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        self.child.try_wait()
    }

    fn stop(&mut self) {
        #[cfg(unix)]
        self.guard.stop();
        let _ = self.child.kill();
    }

    fn reap(&mut self) {
        let _ = self.child.wait();
    }
}

impl<C: Clock> Runner<'_, C> {
    pub(crate) fn remaining(&self, stage: &'static str) -> Result<Duration, Error> {
        let remaining = self.timeout.saturating_sub(self.start.elapsed());
        if remaining.is_zero() {
            return Err(Error::Timeout(stage));
        }
        Ok(remaining)
    }

    pub(crate) fn pause(&self, stage: &'static str, interval: Duration) -> Result<(), Error> {
        self.start.sleep(interval.min(self.remaining(stage)?));
        Ok(())
    }

    fn wait_for_child(
        &self,
        stage: &'static str,
        child: &mut impl RunningChild,
    ) -> Result<ExitStatus, Error> {
        loop {
            let result = match child.poll() {
                // try_wait has already reaped this child, even if we observed it too late.
                Ok(Some(status)) => return self.remaining(stage).map(|_| status),
                Ok(None) => self.pause(stage, Duration::from_millis(40)),
                // A host may have reaped the tool. Its PID is no longer ours.
                #[cfg(unix)]
                Err(error)
                    if error.raw_os_error() == Some(rustix::io::Errno::CHILD.raw_os_error()) =>
                {
                    return Err(error.into());
                }
                Err(error) => Err(error.into()),
            };
            if let Err(error) = result {
                child.stop();
                child.reap();
                return Err(error);
            }
        }
    }
}

impl Runner<'_> {
    pub fn run(
        &self,
        cwd: &Path,
        log: &'static str,
        program: &str,
        args: &[&str],
    ) -> Result<String, Error> {
        self.run_with_lock(cwd, log, program, args, None)
    }

    pub fn run_with_lock(
        &self,
        cwd: &Path,
        log: &'static str,
        program: &str,
        args: &[&str],
        lock: Option<&File>,
    ) -> Result<String, Error> {
        self.remaining(log)?;
        // rustup launches the Cargo of the pinned nightly, for hax or for Miri.
        let extraction = matches!(program, "cargo" | "cargo-hax" | "rustup");
        if extraction {
            settings::check_parents(cwd, cargo_home().as_deref())?;
        }
        let mut command = match program {
            "cargo-hax" => {
                Command::new(cargo_hax().map_err(|source| Error::Launch { stage: log, source })?)
            }
            _ => Command::new(program),
        };
        let purpose = match (program, log) {
            ("cargo-hax", "tools") | ("lake", "mathlib") => Purpose::Tools,
            ("lean" | "lake", _) => Purpose::Lean,
            _ => Purpose::Offline,
        };
        environment::isolate(&mut command, purpose);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(inherited_lock(lock)?)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("CARGO_TERM_COLOR", "never")
            // Keep Lake's optional machine-wide artifact store out of the
            // subject project.
            .env("LAKE_ARTIFACT_CACHE", "false")
            .env("LAKE_RESTORE_ARTIFACTS", "false")
            .env("LAKE_CACHE_DIR", "")
            .env("MATHLIB_NO_CACHE_ON_UPDATE", "1")
            .env("LEAN_ABORT_ON_PANIC", "1");
        if extraction {
            configure_extraction(&mut command, cwd);
        }
        if program == "rustup" && log == "dependencies" {
            // hax compiles with this cfg, which enables more dependencies.
            command.env("RUSTFLAGS", "-Coverflow-checks=yes --cfg hax");
        } else if program == "rustup" {
            configure_miri(&mut command, self.dir);
        }
        if self.verbose {
            eprintln!("[{log}] {program} {}", args.join(" "));
        }
        self.finish(command, log, lock)
            .map_err(|e| environment::explain(e, purpose))
    }

    /// Allow registry credentials and transport settings only for the download.
    /// The caller checks each archive against the lock before unpacking it.
    pub fn fetch(&self, root: &Path) -> Result<(), Error> {
        const STAGE: &str = "fetch";
        self.remaining(STAGE)?;
        let home = cargo_home();
        settings::check_parents(root, home.as_deref())?;
        settings::check_home(home.as_deref(), true)?;
        let args = ["fetch", "--locked"];
        let mut command = Command::new("cargo");
        environment::isolate(&mut command, Purpose::Fetch);
        configure_build(&mut command, root);
        command
            .args(args)
            .current_dir(root)
            .stdin(Stdio::null())
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("CARGO_TERM_COLOR", "never");
        if self.verbose {
            eprintln!("[{STAGE}] cargo {}", args.join(" "));
        }
        // Never put unredacted Cargo output into a retained workspace log.
        let mut output = tempfile::tempfile_in(self.dir)?;
        command
            .stdout(output.try_clone()?)
            .stderr(output.try_clone()?);
        let result = self.run_command(command, STAGE, None);
        output.rewind()?;
        let mut bytes = Vec::new();
        output.read_to_end(&mut bytes)?;
        let file = self.dir.join(format!("{STAGE}.log"));
        let text = String::from_utf8_lossy(&bytes);
        fs::write(&file, environment::redact(&text, home.as_deref()))?;
        let status = result?;
        if !status.success() {
            return Err(Error::Tool {
                stage: STAGE,
                status,
                // A token can span the tail boundary.
                diagnostic: tail(&file)?,
            });
        }
        Ok(())
    }

    /// Run a program built from the user's source. It inherits no variables,
    /// so credentials in the environment stay out of reach. Home and the
    /// temporary directory point into the workspace.
    pub fn run_subject(
        &self,
        log: &'static str,
        program: &Path,
        args: &[&str],
    ) -> Result<(), Error> {
        self.remaining(log)?;
        let private = self.dir.join("run");
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(&private)
            .stdin(Stdio::null())
            .env_clear();
        for name in ["HOME", "USERPROFILE", "TMPDIR", "TMP", "TEMP"] {
            command.env(name, &private);
        }
        if cfg!(windows)
            && let Some(root) = env::var_os("SystemRoot")
        {
            command.env("SystemRoot", root);
        }
        self.finish(command, log, None).map(drop)
    }

    // cargo metadata needs separate streams. Warnings on stderr are not JSON.
    pub(crate) fn run_command(
        &self,
        mut command: Command,
        log: &'static str,
        lock: Option<&File>,
    ) -> Result<ExitStatus, Error> {
        self.remaining(log)?;
        // Only the guard of a process group holds a second copy.
        #[cfg(not(unix))]
        let _ = lock;
        #[cfg(unix)]
        let guard =
            GroupGuard::start(&mut command, lock, self.scratch.as_ref()).map_err(|source| {
                Error::Launch {
                    stage: "command guard",
                    source,
                }
            })?;
        self.remaining(log)?;
        let child = command
            .spawn()
            .map_err(|source| Error::Launch { stage: log, source })?;
        self.wait_for_child(
            log,
            &mut Tool {
                child,
                #[cfg(unix)]
                guard,
            },
        )
    }

    fn finish(
        &self,
        mut command: Command,
        log: &'static str,
        lock: Option<&File>,
    ) -> Result<String, Error> {
        let file = self.dir.join(format!("{log}.log"));
        let output = File::create(&file)?;
        command.stdout(output.try_clone()?).stderr(output);
        let status = self.run_command(command, log, lock)?;
        if !status.success() {
            return Err(Error::Tool {
                stage: log,
                status,
                diagnostic: tail(&file)?,
            });
        }
        // Only protocol logs are parsed. A missing or oversized transcript is a failure.
        match log {
            "hax"
            | "dependencies"
            | "lean"
            | "prove"
            | "audit"
            | "replay"
            | "correspondence"
            | "correspondence-replay"
            | "minmax-replay"
            | "spec-replay" => {
                if file.metadata()?.len() > 4 * 1024 * 1024 {
                    return Err(Error::Evidence(format!("oversized {log} transcript")));
                }
                Ok(fs::read_to_string(file)?)
            }
            _ => Ok(String::new()),
        }
    }
}

// Only shared Lake commands receive a duplicate of the locked descriptor.
// The empty file still reads as EOF. If the parent dies without running
// Drop, the child retains the OS lock while it holds this descriptor.
fn inherited_lock(lock: Option<&File>) -> io::Result<Stdio> {
    let Some(file) = lock else {
        return Ok(Stdio::null());
    };
    if file.metadata()?.len() != 0 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "expected an empty Lake lock file",
        ));
    }
    Ok(Stdio::from(file.try_clone()?))
}

fn tail(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(16 * 1024);
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    // A concurrent fork can briefly retain a descriptor until exec. Use
    // wall time for real release checks, virtual time for budget arithmetic.
    impl<'a> Runner<'a> {
        pub(crate) fn for_test(dir: &'a Path) -> Self {
            Self {
                dir,
                start: Instant::now(),
                timeout: Duration::from_secs(3),
                verbose: false,
                #[cfg(unix)]
                scratch: None,
            }
        }
    }

    // Run a real Cargo without hax, with the caller's Cargo home above the
    // workspace. Each control shows that a setting there has an effect when
    // nothing overrides it.
    #[cfg(unix)]
    #[test]
    fn settings_above_the_workspace_have_no_effect() {
        // An inherited TMPDIR can sit below the developer's own settings.
        let temp = tempfile::tempdir_in("/tmp").unwrap();
        let temp = temp.path().canonicalize().unwrap();
        let root = temp.join("subject");
        let home = temp.join(".cargo");
        fs::create_dir_all(root.join("src")).unwrap();
        fs::create_dir(&home).unwrap();
        fs::write(
            root.join("Cargo.toml"),
            "[package]\nname = 'subject'\nedition = '2024'\n[workspace]\n",
        )
        .unwrap();
        fs::write(
            root.join("src/main.rs"),
            "fn main() { let x = std::env::args().count() as u8 + 254; println!(\"{}\", x + 1); }",
        )
        .unwrap();
        let prepare = |config: &str, isolated: bool| {
            fs::write(home.join("config.toml"), config).unwrap();
            let _ = fs::remove_dir_all(root.join("target"));
            let mut command = Command::new("cargo");
            command.args(["run", "--quiet", "--offline"]);
            command.current_dir(&root).env("CARGO_HOME", &home);
            command.env("CARGO_TARGET_DIR", root.join("target"));
            for (key, _) in env::vars_os() {
                let name = key.as_encoded_bytes();
                if name.starts_with(b"CARGO_PROFILE_")
                    || name.starts_with(b"CARGO_BUILD_RUSTC")
                    || name.starts_with(b"RUSTC")
                    || name.ends_with(b"RUSTFLAGS")
                {
                    command.env_remove(key);
                }
            }
            if isolated {
                configure_extraction(&mut command, &root);
            }
            command
        };
        let run = |config: &str, isolated| prepare(config, isolated).output().unwrap();
        let refuses = |output: std::process::Output, message: &str, config: &str| {
            assert_eq!(output.status.code(), Some(101), "{config}");
            let stderr = String::from_utf8(output.stderr).unwrap();
            assert!(stderr.contains(message), "{config}: {stderr}");
        };
        let overflow = "attempt to add with overflow";
        for config in [
            "[profile.dev]\noverflow-checks = false",
            "[profile.dev.package.subject]\noverflow-checks = false",
            "[build]\nrustflags = ['-Coverflow-checks=off']",
            "[target.'cfg(all())']\nrustflags = ['-Coverflow-checks=off']",
        ] {
            let control = run(config, false);
            assert!(control.status.success(), "{config}: {control:?}");
            assert_eq!(control.stdout.trim_ascii(), b"0", "{config}");
            refuses(run(config, true), overflow, config);
        }
        let mut programs = vec![
            "[build]\nrustc-wrapper = '/nonexistent/tool'",
            "[build]\nrustc-workspace-wrapper = '/nonexistent/tool'",
        ];
        if settings::linker().is_some() {
            programs.push("[target.'cfg(all())']\nlinker = '/nonexistent/tool'");
        }
        for config in programs {
            refuses(run(config, false), "/nonexistent/tool", config);
            settings::check_parents(&root, Some(&home)).unwrap();
            refuses(run(config, true), overflow, config);
            // Charon removes the direct wrapper variables before starting
            // another Cargo. It still reads the enclosing configuration.
            let nested = prepare(config, true)
                .env_remove("RUSTC_WORKSPACE_WRAPPER")
                .env_remove("RUSTC_WRAPPER")
                .output()
                .unwrap();
            refuses(nested, overflow, config);
        }
    }

    #[cfg(unix)]
    #[test]
    fn losing_the_parent_stops_lake_even_if_it_replaces_stdin() {
        use std::os::unix::process::ExitStatusExt;

        let path = tempfile::NamedTempFile::new().unwrap();
        let held = path.reopen().unwrap();
        let next = path.reopen().unwrap();
        held.try_lock().unwrap();
        // Only KILL can stop this tool. It prints a line when it is ready.
        let mut command = Command::new("sh");
        command
            .args(["-c", "trap '' TERM; echo; exec sleep 10"])
            .stdin(Stdio::null())
            .stdout(Stdio::piped());
        let mut guard = GroupGuard::start(&mut command, Some(&held), None).unwrap();
        let mut child = command.spawn().unwrap();
        let ready = child.stdout.as_mut().unwrap();
        ready.read_exact(&mut [0]).unwrap();
        drop(held);
        let contended = next.try_lock();
        // Simulate dying without running Drop. Only EOF can trigger cleanup.
        drop(guard.0.stdin.take());
        let mut tool = Tool { child, guard };
        let status = Runner::for_test(Path::new(".")).wait_for_child("build", &mut tool);
        drop(tool);
        assert!(matches!(contended, Err(fs::TryLockError::WouldBlock)));
        assert_eq!(
            status.unwrap().signal(),
            Some(rustix::process::Signal::KILL.as_raw())
        );
    }

    #[cfg(unix)]
    #[test]
    fn losing_the_parent_during_extraction_cleans_only_the_private_workspace() {
        use std::os::unix::{fs::symlink, process::ExitStatusExt};

        let parent = tempfile::tempdir().unwrap();
        let scratch = tempfile::Builder::new()
            .prefix("verificable-")
            .tempdir_in(parent.path())
            .unwrap();
        let dir = scratch.path().canonicalize().unwrap();
        let outside = parent.path().join("cache");
        fs::create_dir(&outside).unwrap();
        fs::write(outside.join("object"), b"keep").unwrap();
        fs::create_dir(dir.join("target")).unwrap();
        fs::write(dir.join("target/object"), b"private").unwrap();
        symlink(outside.canonicalize().unwrap(), dir.join("packages")).unwrap();
        let mut watcher = ScratchGuard::start(&dir).unwrap();
        let mut command = Command::new("sleep");
        command.arg("10").current_dir(&dir);
        let guard = GroupGuard::start(&mut command, None, Some(&watcher)).unwrap();
        let mut tool = Tool {
            child: command.spawn().unwrap(),
            guard,
        };
        let runner = Runner::for_test(parent.path());

        // Simulate parent termination, closing the scratch pipe first.
        drop(watcher.0.stdin.take());
        assert!(watcher.0.try_wait().unwrap().is_none());
        drop(tool.guard.0.stdin.take());
        let status = runner.wait_for_child("extract", &mut tool).unwrap();
        assert_eq!(
            status.signal(),
            Some(rustix::process::Signal::TERM.as_raw())
        );
        drop(tool);
        while watcher.0.try_wait().unwrap().is_none() {
            runner.pause("cleanup", Duration::from_millis(10)).unwrap();
        }
        assert!(!dir.exists());
        assert_eq!(fs::read(outside.join("object")).unwrap(), b"keep");
    }

    // Every process of the tool holds the pipe open, so end of file means
    // that none is left.
    #[cfg(unix)]
    #[test]
    fn a_tool_that_keeps_starting_processes_leaves_none() {
        const TOOL: &str = "for i in 1 2 3 4 5 6 7 8 9; do
            for j in 1 2 3 4 5 6 7 8; do /bin/sleep 9 & done
        done";
        for round in 0..24 {
            let (mut alive, held) = io::pipe().unwrap();
            let mut command = Command::new("/bin/sh");
            command.args(["-c", TOOL]).stdout(held);
            let mut guard = GroupGuard::start(&mut command, None, None).unwrap();
            let mut child = command.spawn().unwrap();
            drop(command);
            std::thread::sleep(Duration::from_millis(4 + round / 2));
            let start = Instant::now();
            if round % 2 == 0 {
                guard.stop();
            } else {
                drop(guard.0.stdin.take());
            }
            alive.read_to_end(&mut Vec::new()).unwrap();
            assert!(start.elapsed() < Duration::from_secs(5), "round {round}");
            child.wait().unwrap();
        }
    }

    #[cfg(unix)]
    #[test]
    fn interrupted_cleanup_skips_a_replaced_directory() {
        let parent = tempfile::tempdir().unwrap();
        let dir = parent.path().join("verificable-scratch");
        let moved = parent.path().join("moved");
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("original"), b"old").unwrap();
        let mut watcher = ScratchGuard::start(&dir).unwrap();
        fs::rename(&dir, &moved).unwrap();
        fs::create_dir(&dir).unwrap();
        fs::write(dir.join("replacement"), b"new").unwrap();
        drop(watcher.0.stdin.take());
        let runner = Runner::for_test(parent.path());
        while watcher.0.try_wait().unwrap().is_none() {
            runner.pause("cleanup", Duration::from_millis(10)).unwrap();
        }
        assert_eq!(fs::read(dir.join("replacement")).unwrap(), b"new");
        assert_eq!(fs::read(moved.join("original")).unwrap(), b"old");
    }

    #[cfg(unix)]
    #[test]
    fn build_child_keeps_the_lock_after_abrupt_parent_exit() {
        let path = tempfile::NamedTempFile::new().unwrap();
        let held = path.reopen().unwrap();
        let next = path.reopen().unwrap();
        held.try_lock().unwrap();
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(inherited_lock(Some(&held)).unwrap())
            .spawn()
            .unwrap();
        drop(held); // Simulate process termination without an explicit unlock.
        let result = next.try_lock();
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(matches!(result, Err(fs::TryLockError::WouldBlock)));
        // A concurrent fork can briefly retain the descriptor until exec.
        let start = Instant::now();
        loop {
            match next.try_lock() {
                Ok(()) => break,
                Err(fs::TryLockError::WouldBlock) if start.elapsed() < Duration::from_secs(3) => {
                    std::thread::sleep(Duration::from_millis(5));
                }
                Err(error) => panic!("lock not released after child exit: {error}"),
            }
        }
        next.set_len(1).unwrap();
        assert!(inherited_lock(Some(&next)).is_err());
    }

    impl Clock for Cell<Duration> {
        fn elapsed(&self) -> Duration {
            self.get()
        }

        fn sleep(&self, delay: Duration) {
            assert!(!delay.is_zero(), "polling must advance virtual time");
            self.set(self.get() + delay);
        }
    }

    impl Runner<'static, Cell<Duration>> {
        pub(crate) fn simulated(timeout: Duration) -> Self {
            Self {
                dir: Path::new("."),
                start: Cell::new(Duration::ZERO),
                timeout,
                verbose: false,
                #[cfg(unix)]
                scratch: None,
            }
        }
    }

    struct ScriptedChild {
        polls: std::vec::IntoIter<io::Result<Option<ExitStatus>>>,
        cleanup: Vec<&'static str>,
    }

    fn child(polls: Vec<io::Result<Option<ExitStatus>>>) -> ScriptedChild {
        ScriptedChild {
            polls: polls.into_iter(),
            cleanup: vec![],
        }
    }

    impl RunningChild for ScriptedChild {
        fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
            self.polls.next().expect("unexpected poll")
        }

        fn stop(&mut self) {
            self.cleanup.push("stop");
        }

        fn reap(&mut self) {
            self.cleanup.push("reap");
        }
    }

    #[test]
    fn a_second_stage_only_gets_the_remaining_time() {
        let runner = Runner::simulated(Duration::from_millis(41));
        let mut first = child(vec![Ok(None), Ok(Some(ExitStatus::default()))]);
        let status = runner.wait_for_child("check", &mut first).unwrap();
        assert!(status.success());
        assert_eq!(runner.start.elapsed(), Duration::from_millis(40));
        assert!(first.cleanup.is_empty());

        let mut second = child(vec![Ok(None), Ok(None)]);
        assert!(matches!(
            runner.wait_for_child("extract", &mut second),
            Err(Error::Timeout("extract"))
        ));
        assert_eq!(second.cleanup, ["stop", "reap"]);
        assert_eq!(runner.start.elapsed(), runner.timeout);
    }

    #[test]
    fn exit_observed_at_deadline_is_late_but_already_reaped() {
        let runner = Runner::simulated(Duration::from_millis(40));
        let mut exited = child(vec![Ok(None), Ok(Some(ExitStatus::default()))]);
        assert!(matches!(
            runner.wait_for_child("prove", &mut exited),
            Err(Error::Timeout("prove"))
        ));
        assert!(exited.cleanup.is_empty());
    }

    #[test]
    fn polling_error_still_stops_and_reaps_the_child() {
        let runner = Runner::simulated(Duration::from_secs(1));
        let mut failed = child(vec![Err(io::Error::other("poll failed"))]);
        assert!(matches!(
            runner.wait_for_child("build", &mut failed),
            Err(Error::Io(_))
        ));
        assert_eq!(failed.cleanup, ["stop", "reap"]);
    }

    #[cfg(unix)]
    #[test]
    fn lost_child_ownership_never_signals_the_old_pid() {
        let runner = Runner::simulated(Duration::from_secs(1));
        let mut lost = child(vec![Err(rustix::io::Errno::CHILD.into())]);
        assert!(matches!(
            runner.wait_for_child("build", &mut lost),
            Err(Error::Io(_))
        ));
        assert!(lost.cleanup.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn terminates_a_running_process_at_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let runner = Runner {
            dir: temp.path(),
            start: Instant::now(),
            timeout: Duration::from_millis(200),
            verbose: false,
            scratch: None,
        };
        let result = runner.run(temp.path(), "sleeper", "sleep", &["30"]);
        assert!(matches!(result, Err(Error::Timeout("sleeper"))));
        assert!(runner.start.elapsed() < Duration::from_secs(5));
    }
}
