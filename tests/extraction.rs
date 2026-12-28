#![cfg(unix)]
use std::{fs, path::Path, process::Command};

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
        let root = tempfile::tempdir().unwrap();
        let project = root.path().join("project");
        let tmp = project.join("nested");
        let keep = tmp.join("keep");
        fs::create_dir_all(project.join(".cargo")).unwrap();
        fs::create_dir(&tmp).unwrap();
        fs::write(project.join(file), contents).unwrap();

        for path in [None, Some(keep.as_path())] {
            let message = run(root.path(), &tmp, path, None);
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
    // This fixture supplies its own HOME. An inherited TMPDIR under the real
    // home would expose that user's Cargo settings as a second ancestor.
    let root = tempfile::tempdir_in("/tmp").unwrap();
    let cargo = root.path().join(".cargo");
    let tmp = root.path().join("tmp");
    fs::create_dir(&cargo).unwrap();
    fs::create_dir(&tmp).unwrap();
    fs::write(cargo.join("config.toml"), "[net]\noffline = true\n").unwrap();
    for home in [None, Some(cargo.as_path())] {
        let message = run(root.path(), &tmp, None, home);
        assert!(message.contains("cannot start hax"), "{message}");
    }
    let message = run(
        root.path(),
        &tmp,
        None,
        Some(&root.path().join("elsewhere")),
    );
    assert!(message.contains(".cargo/config.toml"), "{message}");
    assert_eq!(tmp.read_dir().unwrap().count(), 0);
}
