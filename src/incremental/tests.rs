use super::*;
use serde_json::json;
use std::{fs, panic::catch_unwind, path::Path};

fn scope<T>(directory: &Path, mode: Mode, check: impl FnOnce() -> T) -> (T, Summary) {
    run(mode, || {
        SESSION.with_borrow_mut(|state| {
            let s = state.as_mut().unwrap();
            s.directory = OnceCell::from(Some(directory.to_path_buf()));
            s.identities.insert(Method::Pbt, Some([3; 32]));
        });
        check()
    })
}

fn entry(left: &str, right: &str) -> Entry {
    let mut key = Key::new();
    key.add(left).add(right);
    Entry::new(Method::Pbt, "probe", Some(key))
}

#[test]
fn scoped_accounting_survives_panic_and_never_reaches_children() {
    assert!(!active());
    let (_, stats) = run(Mode::Refresh, || {
        assert!(active());
        assert!(!std::thread::spawn(active).join().unwrap());
        assert!(catch_unwind(|| run(Mode::Reuse, || panic!("nested"))).is_err());
        for i in 0..520 {
            Entry::new(Method::Fault, &i.to_string(), None);
        }
    });
    assert!(!active());
    assert_eq!(stats.mode, Mode::Refresh);
    assert_eq!(stats.bypassed, 520);
    assert!(stats.truncated);
    assert_eq!(stats.units.len(), 512);
}

#[test]
fn refresh_retires_the_previous_success_even_when_the_new_check_fails() {
    let root = crate::Workspace::create(None).unwrap();
    let attempt = |mode, save| {
        scope(root.dir(), mode, || {
            let mut item = entry("ab", "c");
            let hit = item.lookup(|v| v.as_bool().filter(|&valid| valid));
            if save {
                item.store(&json!(true));
            }
            hit.is_some()
        })
    };
    let (reused, cold) = attempt(Mode::Reuse, true);
    assert!(!reused);
    assert_eq!((cold.executed, cold.stored), (1, 1));
    let (reused, warm) = attempt(Mode::Reuse, true);
    assert!(reused);
    assert_eq!((warm.executed, warm.reused, warm.stored), (0, 1, 0));
    scope(root.dir(), Mode::Reuse, || {
        assert!(entry("a", "bc").lookup(Value::as_bool).is_none());
        bind(b"different configuration");
        assert!(entry("ab", "c").lookup(Value::as_bool).is_none());
    });
    assert!(!attempt(Mode::Refresh, false).0);
    assert!(!attempt(Mode::Reuse, false).0);
}

#[test]
fn a_record_must_match_the_key_shape_size_and_checksum() {
    let scratch = crate::Workspace::create(None).unwrap();
    let path = storage::path(scratch.dir(), [2; 32]);
    let other = storage::path(scratch.dir(), [1; 32]);
    let v = json!({"ok":true,"count":2});
    storage::write(&path, &v).unwrap();
    assert_eq!(storage::read(&path), Some(v));
    fs::copy(&path, &other).unwrap();
    assert!(storage::read(&other).is_none());
    let s = fs::read_to_string(&path).unwrap();
    for broken in [
        s.replace("true", "false"),
        s.replace("\"schema\":1", "\"schema\":3"),
        format!("{s}\n"),
        "{}".to_owned(),
        s[..s.len() - 2].to_owned(),
    ] {
        fs::write(&path, broken).unwrap();
        assert!(storage::read(&path).is_none());
    }
    fs::File::create(&path)
        .unwrap()
        .set_len((1 << 20) + 1)
        .unwrap();
    assert!(storage::read(&path).is_none());
    assert!(storage::write(&path, &json!("x".repeat(1 << 20))).is_err());
}

#[cfg(unix)]
#[test]
fn never_follow_a_record_symlink_or_replace_its_destination() {
    let scratch = crate::Workspace::create(None).unwrap();
    let path = storage::path(scratch.dir(), [2; 32]);
    let original = scratch.dir().join("outside");
    storage::write(&path, &json!(true)).unwrap();
    fs::rename(&path, &original).unwrap();
    std::os::unix::fs::symlink(&original, &path).unwrap();
    assert_eq!(storage::read(&path), None);
    assert!(!storage::invalidate(&path));
    assert!(storage::write(&path, &json!(false)).is_err());
    assert!(path.is_symlink());
    assert!(fs::read_to_string(original).unwrap().contains("true"));
}

#[test]
fn concurrent_successes_leave_one_whole_record() {
    let scratch = crate::Workspace::create(None).unwrap();
    let path = storage::path(scratch.dir(), [7; 32]);
    let start = std::sync::Barrier::new(4);
    std::thread::scope(|thread| {
        for n in 0..4 {
            let path = &path;
            let start = &start;
            thread.spawn(move || {
                start.wait();
                for _ in 0..8 {
                    storage::write(path, &json!([n, n])).unwrap();
                    if let Some(v) = storage::read(path) {
                        assert_eq!(v[0], v[1]);
                    }
                }
            });
        }
    });
    let value = storage::read(&path).unwrap();
    assert!((0..4).any(|n| value == json!([n, n])));
    assert_eq!(fs::read_dir(scratch.dir()).unwrap().count(), 1);
}

#[cfg(windows)]
#[test]
fn an_exclusive_reader_preserves_the_old_record_on_persistent_contention() {
    use std::os::windows::fs::OpenOptionsExt;

    let scratch = crate::Workspace::create(None).unwrap();
    let path = storage::path(scratch.dir(), [8; 32]);
    storage::write(&path, &json!("before")).unwrap();
    let reader = fs::File::options()
        .read(true)
        .share_mode(0)
        .open(&path)
        .unwrap();
    assert!(storage::write(&path, &json!("after")).is_err());
    drop(reader);
    assert_eq!(storage::read(&path), Some(json!("before")));
    assert_eq!(fs::read_dir(scratch.dir()).unwrap().count(), 1);
    storage::write(&path, &json!("after")).unwrap();
    assert_eq!(storage::read(&path), Some(json!("after")));
}

#[test]
fn a_named_retry_after_an_open_batch_cannot_hide_behind_a_prior_success() {
    let scratch = crate::Workspace::create(None).unwrap();
    let (_, stats) = scope(scratch.dir(), Mode::Reuse, || {
        entry("retry", "x").store(&json!(true));
        entry("other", "x").store(&json!(true));
        recheck(|| {
            assert!(entry("retry", "x").lookup(Value::as_bool).is_none());
        });
        assert!(entry("retry", "x").lookup(Value::as_bool).is_none());
        assert_eq!(entry("other", "x").lookup(Value::as_bool), Some(true));
    });
    assert_eq!(stats.mode, Mode::Reuse);
    assert_eq!(stats.reused, 1);
}

#[test]
fn checkpoints_inherit_tool_selection_and_bypass_without_counting_as_test_runs() {
    let root = crate::Workspace::create(None).unwrap();
    let (_, summary) = scope(root.dir(), Mode::Reuse, || {
        bind(b"selected Cargo");
        let (_, saved) = checkpoint(|| entry("prior", "run").store(&json!(true)));
        assert_eq!(saved.stored, 1);
        let read = || checkpoint(|| entry("prior", "run").lookup(Value::as_bool));
        assert_eq!(read().0, Some(true));
        bind(b"changed");
        assert_eq!(read().0, None);
        bypass();
        let (value, skipped) = read();
        assert_eq!(value, None);
        assert_eq!(skipped.bypassed, 1);
    });
    assert!(summary.units.is_empty());
    assert_eq!(summary.stored, 0);
    assert_eq!(summary.reused, 0);
}

#[test]
fn checkpoints_cannot_extend_the_probe_deadline() {
    let deadline = || SESSION.with_borrow(|s| s.as_ref().unwrap().deadline);
    let early = Instant::now();
    let late = early + std::time::Duration::from_secs(60);
    run(Mode::Reuse, || {
        limit_probes(late);
        assert_eq!(deadline(), Some(late));
        limit_probes(early);
        limit_probes(late);
        assert_eq!(deadline(), Some(early));
        checkpoint(|| {
            assert_eq!(deadline(), Some(early));
            limit_probes(late);
            assert_eq!(deadline(), Some(early));
        });
        assert_eq!(deadline(), Some(early));
    });
    run(Mode::Reuse, || assert_eq!(deadline(), None));
}

#[test]
fn compiler_wrapper_changes_block_reuse() {
    use std::{env, process::Command};

    // Each invocation starts with an empty in-memory tool identity map.
    const PROBE: &str = "VERIFICABLE_TEST_WRAPPER_PROBE";
    if env::var_os(PROBE).is_some() {
        let (_, summary) = run(Mode::Reuse, || {
            let mut entry = Entry::new(Method::Fault, "wrapper", Some(Key::new()));
            if entry.lookup(Value::as_bool).is_none() {
                entry.store(&json!(true));
            }
        });
        println!("probe={}", summary.units[0].status);
        return;
    }

    let tmp = tempfile::tempdir().unwrap();
    let dir = tmp.path();
    for tool in ["cargo", "rustc"] {
        fs::write(dir.join(format!("{tool}{}", env::consts::EXE_SUFFIX)), tool).unwrap();
    }
    let probe = |wrapper: &Path, expected: &str| {
        let output = Command::new(env::current_exe().unwrap())
            .args([
                "--exact",
                "incremental::tests::compiler_wrapper_changes_block_reuse",
                "--nocapture",
            ])
            .current_dir(dir)
            .env_remove("CARGO")
            .env_remove("RUSTC")
            .env_remove("RUSTC_WORKSPACE_WRAPPER")
            .env("PATH", dir)
            .env("CARGO_HOME", dir)
            .env("RUSTC_WRAPPER", wrapper)
            .env("VERIFICABLE_INCREMENTAL_DIR", dir.join("records"))
            .env(PROBE, "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        assert!(
            String::from_utf8_lossy(&output.stdout).contains(&format!("probe={expected}")),
            "{output:?}"
        );
    };
    let first = dir.join("first");
    let other = dir.join("other");
    fs::write(&first, "v1").unwrap();
    probe(&first, "executed");
    probe(&first, "reused");
    fs::write(&first, "v2").unwrap();
    probe(&first, "executed");
    fs::rename(&first, &other).unwrap();
    probe(&other, "executed");
    probe(&first, "bypassed");
}
