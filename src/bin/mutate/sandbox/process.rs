use super::Run;
use std::{
    io::{self, Read},
    process::{Child, Command, Stdio},
    sync::mpsc::{self, Receiver, RecvTimeoutError, Sender},
    thread,
    time::{Duration, Instant},
};

// A single JSON inventory can exceed 64 MiB. Keep diagnostics separate
// and stop producers on overflow instead of writing unbounded logs.
const STDOUT_LIMIT: usize = 128 * 1024 * 1024;
const STDERR_LIMIT: usize = 16 * 1024 * 1024;

struct Output {
    stdout: bool,
    bytes: Vec<u8>,
    truncated: bool,
}

fn pipe(stdout: bool, limit: usize, send: Sender<io::Result<Output>>) -> io::Result<Stdio> {
    let (mut reader, writer) = io::pipe()?;
    thread::Builder::new().spawn(move || {
        let mut read = || {
            let mut bytes = Vec::new();
            reader.by_ref().take(limit as u64).read_to_end(&mut bytes)?;
            let truncated = bytes.len() == limit && reader.read(&mut [0])? != 0;
            Ok(Output {
                stdout,
                bytes,
                truncated,
            })
        };
        let _ = send.send(read());
    })?;
    Ok(writer.into())
}

pub(super) fn run(command: Command, timeout: Duration) -> io::Result<Run> {
    capture(command, timeout, STDOUT_LIMIT, STDERR_LIMIT)
}

pub(super) fn capture(
    mut command: Command,
    timeout: Duration,
    stdout_limit: usize,
    stderr_limit: usize,
) -> io::Result<Run> {
    let start = Instant::now();
    let mut run = Run::default();
    if timeout.is_zero() {
        run.timed_out = true;
        return Ok(run);
    }
    let (send, receive) = mpsc::channel();
    command
        .stdin(Stdio::null())
        .stdout(pipe(true, stdout_limit, send.clone())?)
        .stderr(pipe(false, stderr_limit, send)?);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    if start.elapsed() >= timeout {
        run.timed_out = true;
        return Ok(run);
    }
    let mut child = command.spawn()?;
    // Release the parent's writers before waiting for EOF.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let outcome = wait(&mut child, receive, start, timeout, &mut run);
    if run.timed_out || run.truncated || outcome.is_err() {
        stop(&mut child, &command);
    }
    let status = child.wait();
    outcome?;
    let status = status?;
    if !run.timed_out && !run.truncated {
        run.code = status.code();
    }
    Ok(run)
}

fn wait(
    child: &mut Child,
    receive: Receiver<io::Result<Output>>,
    start: Instant,
    timeout: Duration,
    run: &mut Run,
) -> io::Result<()> {
    // Keep the group leader unreaped while any descendant holds a pipe.
    // The timeout covers both readers, including a silent, inherited pipe.
    for _ in 0..2 {
        let remaining = timeout.saturating_sub(start.elapsed());
        let output = match receive.recv_timeout(remaining) {
            Ok(result) => result?,
            Err(RecvTimeoutError::Timeout) => {
                run.timed_out = true;
                return Ok(());
            }
            Err(RecvTimeoutError::Disconnected) => {
                return Err(io::Error::other("lost command output"));
            }
        };
        if output.stdout {
            run.stdout = output.bytes;
        } else {
            run.stderr = output.bytes;
        }
        if output.truncated {
            run.truncated = true;
            return Ok(());
        }
    }
    loop {
        let remaining = timeout.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            run.timed_out = true;
            return Ok(());
        }
        if child.try_wait()?.is_some() {
            run.timed_out = start.elapsed() >= timeout;
            return Ok(());
        }
        thread::sleep(remaining.min(Duration::from_millis(10)));
    }
}

#[cfg(unix)]
fn stop(child: &mut Child, _: &Command) {
    use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

    // As in the proof runner, repeat KILL in case a descendant was forking.
    // Never signal a group after losing ownership of its leader's PID.
    let leader = Pid::from_child(child);
    let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
    for pause in [0, 5, 5] {
        thread::sleep(Duration::from_millis(pause));
        if rustix::io::retry_on_intr(|| waitid(WaitId::Pid(leader), options)).is_err() {
            return;
        }
        if kill_process_group(leader, Signal::KILL).is_err() {
            let _ = child.kill();
        }
    }
}

#[cfg(not(unix))]
fn stop(child: &mut Child, _command: &Command) {
    #[cfg(windows)]
    if matches!(child.try_wait(), Ok(None))
        && let Some(system) = std::env::var_os("SystemRoot")
        && let Some(dir) = _command.get_current_dir()
    {
        let _ = Command::new(std::path::Path::new(&system).join("System32/taskkill.exe"))
            .args(["/F", "/T", "/PID", &child.id().to_string()])
            .current_dir(dir)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
    let _ = child.kill();
}
