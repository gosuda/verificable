//! All child commands share one wall-clock budget, including first-use setup.
use crate::Error;
use std::{
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub(crate) struct Runner<'a> {
    pub dir: &'a Path,
    pub start: Instant,
    pub timeout: Duration,
    pub verbose: bool,
}

impl Runner<'_> {
    pub fn run(
        &self,
        cwd: &Path,
        log: &'static str,
        program: &str,
        args: &[&str],
    ) -> Result<String, Error> {
        let file = self.dir.join(format!("{log}.log"));
        let output = File::create(&file)?;
        let mut command = Command::new(program);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(output.try_clone()?)
            .stderr(output)
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("CARGO_TERM_COLOR", "never")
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
        if self.start.elapsed() >= self.timeout {
            return Err(Error::Timeout(log));
        }
        let mut child = command
            .spawn()
            .map_err(|source| Error::Launch { stage: log, source })?;
        let status = loop {
            let state = child.try_wait();
            if state.is_err() || self.start.elapsed() >= self.timeout {
                if !matches!(state, Ok(Some(_))) {
                    #[cfg(unix)]
                    if let Some(pid) = rustix::process::Pid::from_raw(child.id() as i32) {
                        let _ =
                            rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                }
                state?;
                return Err(Error::Timeout(log));
            }
            if let Some(status) = state? {
                break status;
            }
            std::thread::sleep(Duration::from_millis(40));
        };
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

fn tail(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    let offset = file.metadata()?.len().saturating_sub(16 * 1024);
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = Vec::new();
    file.read_to_end(&mut buf)?;
    Ok(String::from_utf8_lossy(&buf).into_owned())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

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
