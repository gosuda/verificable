#![cfg(unix)]
use rustix::process::{Pid, Signal, kill_process};
use std::{
    fs::{self, File},
    io::Read,
    os::unix::fs::PermissionsExt,
    path::Path,
    process::{Command, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

// An empty PATH isolates the check from the installed toolchain. The first
// Cargo command must never be attempted when an ancestor supplies settings.
fn run(home: &Path, tmp: &Path, keep: Option<&Path>, cargo_home: Option<&Path>) -> String {
    let mut cli = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cli.arg("verificable")
        .env_clear()
        .env("HOME", home)
        .env("TMPDIR", tmp)
        .env("PATH", "");
    if let Some(dir) = keep {
        cli.arg("--keep").arg(dir);
    }
    if let Some(dir) = cargo_home {
        cli.env("CARGO_HOME", dir);
    }
    let output = cli.arg("cases/plain.rs").output().unwrap();
    assert_eq!(output.status.code(), Some(3));
    assert!(output.stdout.is_empty());
    String::from_utf8(output.stderr).unwrap()
}

#[test]
fn ancestor_settings_are_refused_for_scratch_and_retained_workspaces() {
    for (file, contents) in [
        (".cargo/config", "[profile.dev]\noverflow-checks = false\n"),
        (".cargo/config.toml", "[build]\nrustflags = []\n"),
        ("rust-toolchain", "stable\n"),
        ("rust-toolchain.toml", "[toolchain]\nchannel = 'stable'\n"),
    ] {
        let root = verificable::Workspace::create(None).unwrap();
        let project = root.dir().join("project");
        let tmp = project.join("nested");
        let keep = tmp.join("keep");
        fs::create_dir_all(project.join(".cargo")).unwrap();
        fs::create_dir(&tmp).unwrap();
        fs::write(project.join(file), contents).unwrap();

        for path in [None, Some(keep.as_path())] {
            let message = run(root.dir(), &tmp, path, None);
            assert!(message.contains(file), "{message}");
            assert!(message.contains("TMPDIR") && message.contains("--keep"));
            assert_eq!(tmp.read_dir().unwrap().count(), usize::from(path.is_some()));
            assert!(!keep.join("hax.log").exists());
        }
        assert!(keep.join("src/lib.rs").is_file());
        assert_eq!(fs::read_to_string(project.join(file)).unwrap(), contents);
    }
}

#[test]
fn the_users_cargo_home_is_distinct_from_a_project_configuration() {
    // This fixture supplies its own HOME. If your own Cargo settings are in a
    // parent of the workspace, set TMPDIR to a private directory elsewhere.
    let root = verificable::Workspace::create(None).unwrap();
    let cargo = root.dir().join(".cargo");
    let tmp = root.dir().join("tmp");
    fs::create_dir(&cargo).unwrap();
    fs::create_dir(&tmp).unwrap();
    fs::write(cargo.join("config.toml"), "[net]\noffline = true\n").unwrap();
    for home in [None, Some(cargo.as_path())] {
        let message = run(root.dir(), &tmp, None, home);
        assert!(message.contains("cannot start hax"), "{message}");
    }
    let message = run(root.dir(), &tmp, None, Some(&root.dir().join("elsewhere")));
    assert!(message.contains(".cargo/config.toml"), "{message}");
    assert_eq!(tmp.read_dir().unwrap().count(), 0);
}

#[test]
fn a_directory_that_others_can_change_never_holds_a_workspace() {
    use std::os::unix::fs::PermissionsExt;

    let root = verificable::Workspace::create(None).unwrap();
    let shared = root.dir().join("shared");
    fs::create_dir_all(shared.join(".cargo")).unwrap();
    fs::write(
        shared.join(".cargo/config.toml"),
        "[build]\nrustflags = []\n",
    )
    .unwrap();
    fs::set_permissions(&shared, fs::Permissions::from_mode(0o1777)).unwrap();

    // Cargo reads the settings of every parent, so a private directory
    // inside the shared one is not enough.
    let nested = shared.join("nested");
    fs::create_dir(&nested).unwrap();
    fs::set_permissions(&nested, fs::Permissions::from_mode(0o700)).unwrap();

    for tmp in [&shared, &nested] {
        // Without --keep the run continues in the user's own cache directory.
        let message = run(root.dir(), tmp, None, None);
        assert!(message.contains("cannot start hax"), "{message}");
        let own = root.dir().join(".cache/verificable/work");
        assert_eq!(own.read_dir().unwrap().count(), 0);

        let message = run(root.dir(), tmp, Some(&tmp.join("keep")), None);
        let reason = format!("{} is writable by every user", shared.display());
        assert!(message.contains(&reason), "{message}");
        assert!(message.contains("--keep"), "{message}");
        assert!(!tmp.join("keep").exists());
    }
    assert_eq!(nested.read_dir().unwrap().count(), 0);
}

// Real tools start processes of their own, so this stand-in leaves one in the
// background. Both hold the pipe open for as long as they live. No signal
// handler runs in Verificable, not even for SIGTERM.
#[test]
fn an_interrupted_run_leaves_no_process_and_no_workspace() {
    const TOOL: &str = "#!/bin/sh\nexec 3> \"$HOME/alive\"\n/bin/sleep 30 &\n/bin/sleep 30\n";
    for signal in [Signal::TERM, Signal::KILL] {
        let root = verificable::Workspace::create(None).unwrap();
        let (bin, tmp) = (root.dir().join("bin"), root.dir().join("tmp"));
        fs::create_dir(&bin).unwrap();
        fs::create_dir(&tmp).unwrap();
        fs::write(bin.join("cargo-hax"), TOOL).unwrap();
        fs::set_permissions(bin.join("cargo-hax"), fs::Permissions::from_mode(0o700)).unwrap();
        let alive = root.dir().join("alive");
        assert!(
            Command::new("mkfifo")
                .arg(&alive)
                .status()
                .unwrap()
                .success()
        );
        let mut cli = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["verificable", "cases/plain.rs"])
            .env_clear()
            .env("HOME", root.dir())
            .env("TMPDIR", &tmp)
            .env("PATH", &bin)
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let (started, ready) = mpsc::channel();
        let tools = thread::spawn(move || {
            // This waits until the tool has opened the other end.
            let mut pipe = File::open(alive).unwrap();
            started.send(()).unwrap();
            pipe.read_to_end(&mut Vec::new()).unwrap();
        });
        let limit = Duration::from_secs(15);
        ready.recv_timeout(limit).expect("the tool did not start");
        assert_eq!(tmp.read_dir().unwrap().count(), 1);
        kill_process(Pid::from_child(&cli), signal).unwrap();
        let start = Instant::now();
        assert!(!cli.wait().unwrap().success());
        tools.join().unwrap();
        while tmp.read_dir().unwrap().count() != 0 && start.elapsed() < limit {
            thread::sleep(Duration::from_millis(20));
        }
        assert!(start.elapsed() < limit, "{signal:?}");
    }
}
