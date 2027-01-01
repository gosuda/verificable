//! As in the proof runner, use pipe lifetimes instead of process-wide
//! signal handlers. Ctrl-C can kill the CLI before TempDir runs its Drop.
use std::{
    io,
    os::{fd::AsFd, unix::process::CommandExt},
    path::Path,
    process::{Child, Command, Stdio},
    thread,
    time::Duration,
};

pub(super) struct Scratch(Child);

impl Scratch {
    pub(super) fn start(dir: &Path) -> io::Result<Self> {
        // Work from the open directory. Never follow links, traverse a
        // mounted filesystem or clean a replacement at the same path.
        const CLEAN: &str = r#"
            while read -r unused; do :; done
            case "${1##*/}" in verificable-mutate-*) ;; *) exit 1 ;; esac
            [ ! -L "$1" ] && [ . -ef "$1" ] || exit 1
            /usr/bin/find -P . -xdev -depth -mindepth 1 -delete
            [ . -ef "$1" ] && /bin/rmdir "$1"
        "#;
        Command::new("/bin/sh")
            .env_clear()
            .current_dir(dir)
            .args(["-c", CLEAN, "verificable-cleanup"])
            .arg(dir)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .process_group(0)
            .spawn()
            .map(Self)
    }

    fn hold(&self) -> io::Result<Stdio> {
        let writer = self.0.stdin.as_ref().expect("piped scratch guard");
        Ok(writer.as_fd().try_clone_to_owned()?.into())
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        // On normal exit TempDir has already removed the tree.
        if matches!(self.0.try_wait(), Ok(None)) {
            let _ = self.0.kill();
        }
        let _ = self.0.wait();
    }
}

pub(super) struct Group(Child);

impl Group {
    pub(super) fn start(command: &mut Command, scratch: Option<&Scratch>) -> io::Result<Self> {
        // On EOF the CLI has gone away. Keep a writer to the cleanup pipe
        // until the private group has stopped, including Cargo's children.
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
            .stdout(Stdio::null())
            .stderr(scratch.map_or_else(|| Ok(Stdio::null()), Scratch::hold)?)
            .process_group(0)
            .spawn()?;
        command.process_group(leader.id() as i32);
        Ok(Self(leader))
    }
}

impl Drop for Group {
    fn drop(&mut self) {
        use rustix::process::{Pid, Signal, WaitId, WaitIdOptions, kill_process_group, waitid};

        // Repeat KILL in case a descendant was forking. The unreaped
        // guard owns the group ID even if the command already exited.
        let leader = Pid::from_child(&self.0);
        let options = WaitIdOptions::EXITED | WaitIdOptions::NOHANG | WaitIdOptions::NOWAIT;
        for pause in [0, 5, 5] {
            thread::sleep(Duration::from_millis(pause));
            if rustix::io::retry_on_intr(|| waitid(WaitId::Pid(leader), options)).is_err() {
                return;
            }
            if kill_process_group(leader, Signal::KILL).is_err() {
                let _ = self.0.kill();
            }
        }
        let _ = self.0.wait();
    }
}

#[cfg(test)]
#[test]
fn the_cleanup_guard_leaves_a_replaced_directory_alone() {
    use std::{fs, time::Instant};
    let parent = tempfile::tempdir().unwrap();
    let path = parent.path().join("verificable-mutate-original");
    let moved = parent.path().join("moved");
    fs::create_dir(&path).unwrap();
    fs::write(path.join("file"), "old").unwrap();
    let mut guard = Scratch::start(&path).unwrap();
    fs::rename(&path, &moved).unwrap();
    fs::create_dir(&path).unwrap();
    fs::write(path.join("file"), "new").unwrap();
    drop(guard.0.stdin.take());
    let start = Instant::now();
    while guard.0.try_wait().unwrap().is_none() {
        assert!(start.elapsed() < Duration::from_secs(5));
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(fs::read(path.join("file")).unwrap(), b"new");
    assert_eq!(fs::read(moved.join("file")).unwrap(), b"old");
}
