use super::*;

const SOURCE: &str = r#"
pub fn refund() -> u8 { 7 }
#[test]
fn pays_in_full() { assert_eq!(refund(), 7); }
"#;

const MANIFEST: &str =
    "[package]\nname = 'refund'\nversion = '0.1.0'\nedition = '2024'\n[workspace]\n";
const LOCK: &str = "version = 4\n\n[[package]]\nname = \"refund\"\nversion = \"0.1.0\"\n";

fn project() -> TempDir {
    populate(tempfile::tempdir().unwrap())
}

fn populate(dir: TempDir) -> TempDir {
    fs::create_dir(dir.path().join("src")).unwrap();
    fs::write(dir.path().join("Cargo.toml"), MANIFEST).unwrap();
    fs::write(dir.path().join("Cargo.lock"), LOCK).unwrap();
    fs::write(dir.path().join("src/lib.rs"), SOURCE).unwrap();
    dir
}

fn cargo_test(work: &Work) -> Run {
    let mut command = Command::new(env!("CARGO"));
    command.args(["test", "--locked", "--offline", "--lib"]);
    let run = work.run(command, Duration::from_secs(60)).unwrap();
    assert!(!run.timed_out && !run.truncated, "{run:?}");
    run
}

#[test]
fn cargo_rebuilds_a_mutation_even_with_a_stale_timestamp() {
    let original = project();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let baseline = cargo_test(&sandbox.fresh().unwrap());
    assert_eq!(
        baseline.code,
        Some(0),
        "{}",
        String::from_utf8_lossy(&baseline.stderr)
    );
    assert!(String::from_utf8_lossy(&baseline.stdout).contains("1 passed"));

    let mutant = sandbox.fresh().unwrap();
    let file = mutant.root().join("src/lib.rs");
    fs::write(&file, SOURCE.replace("{ 7 }", "{ 8 }")).unwrap();
    fs::File::options()
        .write(true)
        .open(file)
        .unwrap()
        .set_modified(SystemTime::UNIX_EPOCH)
        .unwrap();
    let result = cargo_test(&mutant);
    assert_eq!(result.code, Some(101));
    assert!(String::from_utf8_lossy(&result.stdout).contains("pays_in_full ... FAILED"));

    let broken = sandbox.fresh().unwrap();
    fs::write(
        broken.root().join("src/lib.rs"),
        r#"compile_error!("broken mutation");"#,
    )
    .unwrap();
    let failed = cargo_test(&broken);
    assert_eq!(failed.code, Some(101));
    assert!(String::from_utf8_lossy(&failed.stderr).contains("broken mutation"));
    assert!(!String::from_utf8_lossy(&failed.stdout).contains("pays_in_full ... ok"));
    assert_eq!(cargo_test(&sandbox.fresh().unwrap()).code, Some(0));
    assert_eq!(
        fs::read(original.path().join("src/lib.rs")).unwrap(),
        SOURCE.as_bytes()
    );
    assert_eq!(
        fs::read(original.path().join("Cargo.lock")).unwrap(),
        LOCK.as_bytes()
    );
    assert!(!original.path().join("target").exists());
}

#[test]
fn fresh_copies_start_from_the_snapshot_and_clean_up_independently() {
    let original = project();
    let root = original.path();
    let artifacts = [
        ".git",
        "target",
        "nested/target",
        ".work",
        "mutants.out",
        "mutants.out.old",
    ];
    for dir in artifacts {
        fs::create_dir_all(root.join(dir)).unwrap();
        fs::write(root.join(dir).join("output"), b"stale").unwrap();
    }
    fs::write(root.join("src/lib.rs.tmp"), "temporary").unwrap();
    fs::write(root.join("fixture"), [0, 255]).unwrap();
    let sandbox = Sandbox::new(root).unwrap();
    let pristine = sandbox.pristine().to_owned();
    fs::write(root.join("src/lib.rs"), "unrelated edit").unwrap();
    let first = sandbox.fresh().unwrap();
    let path = first.root().to_owned();
    assert!(!path.starts_with(root));
    assert_eq!(fs::read(path.join("fixture")).unwrap(), [0, 255]);
    for excluded in artifacts.into_iter().chain(["src/lib.rs.tmp"]) {
        assert!(!path.join(excluded).exists(), "{excluded}");
    }
    fs::write(path.join("src/lib.rs"), "mutation").unwrap();
    fs::write(path.join("Cargo.lock"), "changed by a build").unwrap();
    fs::write(path.join("residue"), "left over").unwrap();
    let second = sandbox.fresh().unwrap();
    drop(first);
    assert!(!path.exists());
    for copy in [second.root(), &pristine] {
        assert_eq!(fs::read_to_string(copy.join("src/lib.rs")).unwrap(), SOURCE);
        assert_eq!(fs::read_to_string(copy.join("Cargo.lock")).unwrap(), LOCK);
        assert!(!copy.join("residue").exists());
    }
    drop(sandbox);
    assert!(second.root().is_dir());
    drop(second);
    assert!(!pristine.exists());
    assert_eq!(fs::read(root.join("fixture")).unwrap(), [0, 255]);
    assert_eq!(
        fs::read_to_string(root.join("src/lib.rs")).unwrap(),
        "unrelated edit"
    );
    assert_eq!(fs::read_to_string(root.join("Cargo.lock")).unwrap(), LOCK);
    assert!(root.join(".git/output").exists());
}

#[test]
fn no_lockfile_is_created_in_the_original_or_future_copies() {
    let original = project();
    let lock = original.path().join("Cargo.lock");
    fs::remove_file(&lock).unwrap();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let work = sandbox.fresh().unwrap();
    fs::write(work.root().join("Cargo.lock"), "generated").unwrap();
    assert!(!sandbox.fresh().unwrap().root().join("Cargo.lock").exists());
    assert!(!sandbox.pristine().join("Cargo.lock").exists());
    assert!(!lock.exists());
}

#[test]
fn only_a_cargo_project_root_is_accepted() {
    let original = project();
    let root = original.path();
    assert!(copy::snapshot(root, &root.join("src")).is_err());
    assert_eq!(fs::read_dir(root.join("src")).unwrap().count(), 1);
    assert!(Sandbox::new(&root.join("src/..")).is_err());
    assert!(Sandbox::new(&root.join("src")).is_err());
    assert!(Sandbox::new(&root.join("Cargo.toml")).is_err());
    fs::remove_file(root.join("Cargo.lock")).unwrap();
    fs::create_dir(root.join("Cargo.lock")).unwrap();
    assert!(Sandbox::new(root).is_err());
    fs::remove_dir(root.join("Cargo.lock")).unwrap();
    fs::remove_file(root.join("Cargo.toml")).unwrap();
    fs::create_dir(root.join("Cargo.toml")).unwrap();
    assert!(Sandbox::new(root).is_err());
}

#[cfg(unix)]
#[test]
fn links_special_files_and_ambiguous_names_are_rejected() {
    use std::os::unix::{ffi::OsStrExt, fs::symlink, net::UnixListener};
    // Keep the socket path short even when the outer test set a long TMPDIR.
    let original = populate(tempfile::tempdir_in("/tmp").unwrap());
    let root = original.path();
    let outside = tempfile::tempdir_in("/tmp").unwrap();
    let alias = outside.path().join("alias");
    symlink(root, &alias).unwrap();
    assert!(Sandbox::new(&alias).is_err());
    assert!(Sandbox::new(&alias.join("")).is_err());
    let link = root.join("src/alias");
    for target in [outside.path(), &outside.path().join("missing")] {
        symlink(target, &link).unwrap();
        assert!(Sandbox::new(root).is_err());
        fs::remove_file(&link).unwrap();
    }
    fs::hard_link(root.join("Cargo.toml"), &link).unwrap();
    assert!(Sandbox::new(root).is_err());
    fs::remove_file(&link).unwrap();
    let _socket = UnixListener::bind(&link).unwrap();
    assert!(Sandbox::new(root).is_err());
    fs::remove_file(&link).unwrap();
    for bytes in [
        b"a\nb".as_slice(),
        b"C:\\escape",
        b"..\\escape",
        // APFS rejects invalid UTF-8 before the snapshot can see it.
        #[cfg(not(target_os = "macos"))]
        b"invalid\xff",
    ] {
        let name = root.join(std::ffi::OsStr::from_bytes(bytes));
        fs::write(&name, "invalid").unwrap();
        assert!(Sandbox::new(root).is_err(), "{name:?}");
        fs::remove_file(name).unwrap();
    }
    let manifest = root.join("Cargo.toml");
    fs::rename(&manifest, outside.path().join("manifest")).unwrap();
    symlink(outside.path().join("manifest"), &manifest).unwrap();
    assert!(Sandbox::new(root).is_err());
}

#[test]
fn a_zero_budget_starts_no_process() {
    let original = project();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let work = sandbox.fresh().unwrap();
    let result = work
        .run(Command::new("never-start-this-program"), Duration::ZERO)
        .unwrap();
    assert!(result.timed_out);
    assert_eq!(result.code, None);
    assert!(
        work.run(Command::new("no-such-program"), Duration::from_secs(2))
            .is_err()
    );
}

#[cfg(unix)]
fn shell(script: &str) -> Command {
    let mut command = Command::new("/bin/sh");
    command.args(["-c", script]);
    command
}

#[cfg(unix)]
#[test]
fn commands_use_the_copy_and_an_external_offline_build_cache() {
    let original = project();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let work = sandbox.fresh().unwrap();
    let mut command = shell(
        r#"
        set -eu
        [ "$CARGO_NET_OFFLINE" = true ]
        [ "$VERIFICABLE_INCREMENTAL" = off ]
        [ "$VERIFICABLE_CHECK_ACTIVE" = 1 ]
        [ "$CARGO_TARGET_DIR" = "$CARGO_BUILD_TARGET_DIR" ]
        [ "$CARGO_TARGET_DIR" = "$CARGO_BUILD_BUILD_DIR" ]
        [ "$PWD" = "$(pwd -P)" ]
        [ -d "$CARGO_TARGET_DIR" ]
        printf 'compiled' > "$CARGO_TARGET_DIR/marker"
        printf 'generated' > produced
        printf '%s' "$CARGO_TARGET_DIR"
        printf 'diagnostic' >&2
        exit 11
    "#,
    );
    command
        .current_dir(original.path())
        .env("CARGO_NET_OFFLINE", "false")
        .env("CARGO_BUILD_TARGET_DIR", original.path())
        .env("CARGO_BUILD_BUILD_DIR", original.path())
        .env("CARGO_TARGET_DIR", original.path());
    let run = work.run(command, Duration::from_secs(5)).unwrap();
    assert_eq!(run.code, Some(11), "{run:?}");
    assert!(!run.timed_out && !run.truncated);
    assert_eq!(run.stderr, b"diagnostic");
    let target = PathBuf::from(String::from_utf8(run.stdout).unwrap());
    assert!(target.is_absolute());
    assert!(!target.starts_with(work.root()) && !target.starts_with(sandbox.pristine()));
    assert!(!target.starts_with(original.path().canonicalize().unwrap()));
    assert_eq!(fs::read(target.join("marker")).unwrap(), b"compiled");
    assert!(work.root().join("produced").is_file());
    assert!(!original.path().join("produced").exists());
    assert!(!original.path().join("marker").exists());
    drop(work);
    let next = sandbox.fresh().unwrap();
    // Make the cache reusable even on a filesystem with coarse timestamps.
    let later = SystemTime::now() + Duration::from_secs(10);
    for input in &next.inputs {
        fs::File::options()
            .write(true)
            .open(input)
            .unwrap()
            .set_modified(later)
            .unwrap();
    }
    let probe = shell(r#"test ! -f produced && cat "$CARGO_TARGET_DIR/marker""#);
    let reused = next.run(probe, Duration::from_secs(5)).unwrap();
    assert_eq!(reused.code, Some(0));
    assert_eq!(reused.stdout, b"compiled");
    drop(next);
    drop(sandbox);
    assert!(!target.exists());
}

#[cfg(unix)]
#[test]
fn a_previous_test_cannot_redirect_the_next_build_through_a_target_link() {
    use std::os::unix::fs::symlink;
    let original = project();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let target = sandbox.storage.dir.path().join("target");
    let outside = tempfile::tempdir().unwrap();
    fs::write(outside.path().join("keep"), "unrelated").unwrap();
    fs::remove_dir(&target).unwrap();
    symlink(outside.path(), target).unwrap();
    let work = sandbox.fresh().unwrap();
    let command = shell(r#"echo compiled > "$CARGO_TARGET_DIR/artifact""#);
    assert_eq!(
        work.run(command, Duration::from_secs(5)).unwrap().code,
        Some(0)
    );
    drop(work);
    drop(sandbox);
    assert!(!outside.path().join("artifact").exists());
    assert_eq!(fs::read(outside.path().join("keep")).unwrap(), b"unrelated");
}

#[cfg(unix)]
#[test]
fn both_streams_have_independent_byte_limits() {
    let original = project();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let work = sandbox.fresh().unwrap();
    let capture = |script| {
        let mut command = shell(script);
        command.current_dir(work.root());
        process::capture(command, Duration::from_secs(5), 4, 3, Some(&work.storage)).unwrap()
    };
    let exact = capture(r"printf 'a\000b\377'; printf 'err' >&2");
    assert_eq!(exact.code, Some(0));
    assert_eq!(exact.stdout, b"a\0b\xff");
    assert_eq!(exact.stderr, b"err");
    assert!(!exact.truncated && !exact.timed_out);
    for script in [
        "printf extra",
        "printf more >&2",
        "while :; do printf flood; done",
    ] {
        let run = capture(script);
        assert!(run.truncated && !run.timed_out, "{run:?}");
        assert_eq!(run.code, None);
        assert!(run.stdout.len() <= 4 && run.stderr.len() <= 3);
    }
    let signaled = capture("kill -TERM $$");
    assert_eq!(signaled.code, None);
    assert!(!signaled.truncated && !signaled.timed_out);
}

#[cfg(unix)]
#[test]
fn timeout_stops_descendants_even_if_the_parent_already_exited() {
    let original = project();
    let sandbox = Sandbox::new(original.path()).unwrap();
    let work = sandbox.fresh().unwrap();
    for parent in ["wait", "exit 0"] {
        let command = shell(&format!(
            "(sleep 1; echo escaped > leaked) & echo started > started; {parent}"
        ));
        let start = Instant::now();
        let run = work.run(command, Duration::from_millis(250)).unwrap();
        assert!(run.timed_out && start.elapsed() < Duration::from_secs(5));
        assert_eq!(run.code, None);
        fs::remove_file(work.root().join("started")).unwrap();
    }
    let silent = shell("exec >/dev/null 2>&1; exec /bin/sleep 30");
    let run = work.run(silent, Duration::from_millis(100)).unwrap();
    assert!(run.timed_out);
    assert_eq!(run.code, None);
    std::thread::sleep(Duration::from_secs(1));
    assert!(!work.root().join("leaked").exists());
}
