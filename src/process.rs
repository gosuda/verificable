//! All child commands share one wall-clock budget, including first-use setup.
use crate::Error;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    process::{Child, Command, ExitStatus, Stdio},
    time::{Duration, Instant},
};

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
}

trait RunningChild {
    fn poll(&mut self) -> io::Result<Option<ExitStatus>>;
    fn stop(&mut self);
    fn reap(&mut self);
}

impl RunningChild for Child {
    fn poll(&mut self) -> io::Result<Option<ExitStatus>> {
        self.try_wait()
    }

    fn stop(&mut self) {
        #[cfg(unix)]
        if let Some(pid) = rustix::process::Pid::from_raw(self.id() as i32) {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = self.kill();
    }

    fn reap(&mut self) {
        let _ = self.wait();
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
        let file = self.dir.join(format!("{log}.log"));
        let output = File::create(&file)?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(noninteractive_input(lock)?)
            .stdout(output.try_clone()?)
            .stderr(output)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("CARGO_TERM_COLOR", "never")
            // Keep Lake's optional machine-wide artifact store out of the
            // subject project, even if the invoking shell enabled it.
            .env("LAKE_ARTIFACT_CACHE", "false")
            .env("LAKE_RESTORE_ARTIFACTS", "false")
            .env("LAKE_CACHE_DIR", "")
            .env("MATHLIB_NO_CACHE_ON_UPDATE", "1")
            .env("LEAN_ABORT_ON_PANIC", "1");
        for key in [
            "CARGO_TARGET_DIR",
            "CARGO_BUILD_BUILD_DIR",
            "CARGO_ENCODED_RUSTFLAGS",
            "RUSTFLAGS",
            "RUSTC_WRAPPER",
            "RUSTC_WORKSPACE_WRAPPER",
            "ELAN_TOOLCHAIN",
            "LEAN_PATH",
            "LEAN_SRC_PATH",
            "LEAN_SYSROOT",
            "LAKE_PACKAGES_DIR",
        ] {
            command.env_remove(key);
        }
        if self.verbose {
            eprintln!("[{log}] {program} {}", args.join(" "));
        }
        #[cfg(unix)]
        {
            use std::os::unix::process::CommandExt;
            command.process_group(0);
        }
        self.remaining(log)?;
        let mut child = command
            .spawn()
            .map_err(|source| Error::Launch { stage: log, source })?;
        let status = self.wait_for_child(log, &mut child)?;
        if !status.success() {
            return Err(Error::Tool {
                stage: log,
                status,
                diagnostic: tail(&file)?,
            });
        }
        // Only protocol logs are parsed. A missing or oversized transcript is a failure.
        match log {
            "hax" | "lean" | "prove" | "audit" | "replay" => {
                if file.metadata()?.len() > 4 * 1024 * 1024 {
                    return Err(Error::Evidence(format!("oversized {log} transcript")));
                }
                Ok(fs::read_to_string(file)?)
            }
            _ => Ok(String::new()),
        }
    }
}

// Only shared Lake writers receive a duplicate of the locked descriptor.
// The empty file still reads as EOF. If the parent dies without running
// Drop, the child retains the OS lock while it holds this descriptor.
fn noninteractive_input(lock: Option<&File>) -> io::Result<Stdio> {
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

    #[cfg(unix)]
    #[test]
    fn build_child_keeps_the_lock_after_abrupt_parent_exit() {
        let path = tempfile::NamedTempFile::new().unwrap();
        let held = path.reopen().unwrap();
        let next = path.reopen().unwrap();
        held.try_lock().unwrap();
        let mut child = Command::new("sleep")
            .arg("30")
            .stdin(noninteractive_input(Some(&held)).unwrap())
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
        assert!(noninteractive_input(Some(&next)).is_err());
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
    fn terminates_a_running_process_at_deadline() {
        let temp = tempfile::tempdir().unwrap();
        let runner = Runner {
            dir: temp.path(),
            start: Instant::now(),
            timeout: Duration::from_millis(200),
            verbose: false,
        };
        let result = runner.run(temp.path(), "sleeper", "sleep", &["30"]);
        assert!(matches!(result, Err(Error::Timeout("sleeper"))));
        assert!(runner.start.elapsed() < Duration::from_secs(5));
    }
}
