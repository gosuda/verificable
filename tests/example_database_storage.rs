//! Use synthetic failure objects to exercise storage without executing a
//! subject. Actual generated inputs and replay are in example_database.rs.
#![cfg(any(unix, windows))]

use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Barrier,
    time::{Duration, Instant},
};
use verificable::{
    Error,
    testing::{Edition, Tester, corpus::examples::Database},
};

const SOURCE: &str = "pub fn fee(x: u8) { panic!(\"private\") }";

fn setup() -> (tempfile::TempDir, PathBuf, PathBuf, Database) {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("sensitive-name.rs");
    fs::write(&source, SOURCE).unwrap();
    let dir = root.path().join("private");
    let database = Database::open(&source, Edition::Rust2024, Some(&dir))
        .unwrap()
        .unwrap();
    (root, source, dir, database)
}

fn failure(n: u8) -> Value {
    json!({
        "method":"pbt", "kind":"function_panicked", "message":"private diagnostics",
        "input":{"x":n.to_string()}, "result":null, "order":[], "shrunk":false,
        "replay":format!("v1-{n:02x}"), "reproduced":true,
    })
}

fn save(db: &Database, n: u8) -> Result<bool, Error> {
    db.save("fee", &format!("v1-{n:02x}"), &failure(n))
}

fn record(dir: &Path) -> PathBuf {
    let mut entries = fs::read_dir(dir)
        .unwrap()
        .map(|p| p.unwrap().path())
        .filter(|p| p.extension().is_some_and(|ext| ext == "json"));
    let file = entries.next().unwrap();
    assert!(entries.next().is_none());
    file
}

#[test]
fn separate_by_absolute_file_function_and_edition_but_keep_identity_after_edits() {
    let (root, source, dir, database) = setup();
    assert_eq!(database.content_id("fee").unwrap(), None);
    assert!(!dir.exists());
    assert!(save(&database, 1).unwrap());
    let original = database.content_id("fee").unwrap().unwrap();
    let bytes = fs::read_to_string(record(&dir)).unwrap();
    for private in [
        "sensitive-name",
        SOURCE,
        "private diagnostics",
        "function_panicked",
        "\"fee\"",
    ] {
        assert!(!bytes.contains(private));
    }
    assert!(!save(&database, 1).unwrap());
    fs::write(&source, "pub fn fee(x: u8) {}").unwrap();
    let reopened =
        |path: &Path, edition| Database::open(path, edition, Some(&dir)).unwrap().unwrap();
    let same = reopened(&root.path().join("./sensitive-name.rs"), Edition::Rust2024);
    assert_eq!(same.content_id("fee").unwrap().unwrap(), original);
    assert!(same.content_id("other").unwrap().is_none());
    let old = reopened(&source, Edition::Rust2021);
    assert!(old.content_id("fee").unwrap().is_none());
    let other = root.path().join("elsewhere");
    fs::create_dir(&other).unwrap();
    let other = other.join("sensitive-name.rs");
    fs::write(&other, SOURCE).unwrap();
    assert!(
        reopened(&other, Edition::Rust2024)
            .content_id("fee")
            .unwrap()
            .is_none()
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::{PermissionsExt, symlink};
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o077, 0);
        assert_eq!(
            fs::metadata(record(&dir)).unwrap().permissions().mode() & 0o077,
            0
        );
        let alias = root.path().join("alias.rs");
        symlink(&source, &alias).unwrap();
        assert_eq!(
            reopened(&alias, Edition::Rust2024)
                .content_id("fee")
                .unwrap()
                .unwrap(),
            original
        );
    }
}

#[test]
fn reject_invalid_and_unconfirmed_evidence_before_creating_any_directory() {
    let (_root, _source, dir, database) = setup();
    for (field, value) in [
        ("method", json!("dst")),
        ("kind", json!("timed_out")),
        ("kind", json!("crashed")),
        ("input", json!({"x":42})),
        ("result", json!([])),
        ("order", json!([0])),
        ("reproduced", json!(false)),
        ("reproduced", Value::Null),
        ("message", Value::Null),
        ("replay_available", json!(false)),
        ("replay", json!("v1-02")),
        ("input_truncated", json!(true)),
        ("truncated", json!(true)),
    ] {
        let mut edited = failure(1);
        edited[field] = value;
        assert!(database.save("fee", "v1-01", &edited).is_err(), "{field}");
    }
    for bad in [
        "",
        "v1-1",
        "v1-8000",
        "v1-FF",
        "v1-_00x1_",
        "v1-_00x65537_",
        "v1-_00x18446744073709551615_",
        "v1-00;echo",
        "v1-__",
        &format!("v1-{}", "01".repeat(12_000)),
    ] {
        let mut edited = failure(1);
        edited["replay"] = json!(bad);
        assert!(database.save("fee", bad, &edited).is_err(), "{bad}");
    }
    assert!(!dir.exists());
}

#[test]
fn damage_is_never_treated_as_an_empty_record_or_silently_replaced() {
    let (_root, _source, dir, database) = setup();
    assert!(save(&database, 1).unwrap());
    let path = record(&dir);
    let original = fs::read(&path).unwrap();
    let mut modified: Value = serde_json::from_slice(&original).unwrap();
    modified["cases"][0]["tape"] = json!("v1-02");
    for bytes in [
        Vec::new(),
        b"{}".to_vec(),
        vec![0; 400 * 1024 + 1],
        serde_json::to_vec(&modified).unwrap(),
        [original.as_slice(), b"\n"].concat(),
    ] {
        fs::write(&path, &bytes).unwrap();
        assert!(database.content_id("fee").is_err());
        let (report, _) = database
            .run(&Tester::default(), SOURCE, Some("fee"), true)
            .unwrap();
        assert!(report.error.is_some());
        assert_eq!(report.exit_code(), 2);
        assert!(save(&database, 2).is_err());
        assert_eq!(fs::read(&path).unwrap(), bytes);
    }
    fs::write(&path, &original).unwrap();
    assert!(database.content_id("fee").unwrap().is_some());
    assert!(database.save("other", "v1-02", &failure(2)).unwrap());
    let foreign = fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .find(|p| *p != path && p.extension().is_some_and(|s| s == "json"))
        .unwrap();
    fs::copy(foreign, &path).unwrap();
    assert!(database.content_id("fee").is_err());
}

#[test]
fn concurrent_writers_merge_and_the_oldest_distinct_case_is_evicted_at_capacity() {
    let (_root, _source, dir, database) = setup();
    let barrier = Barrier::new(12);
    std::thread::scope(|scope| {
        let handles: Vec<_> = (0..12)
            .map(|i| {
                let start = &barrier;
                let db = &database;
                scope.spawn(move || {
                    start.wait();
                    save(db, i % 8).unwrap()
                })
            })
            .collect();
        assert_eq!(
            handles
                .into_iter()
                .map(|h| h.join().unwrap())
                .filter(|x| *x)
                .count(),
            8
        );
    });
    let count = || {
        let value: Value = serde_json::from_slice(&fs::read(record(&dir)).unwrap()).unwrap();
        value["cases"].as_array().unwrap().len()
    };
    assert_eq!(count(), 8);
    let previous = database.content_id("fee").unwrap();
    for n in 8..24 {
        assert!(save(&database, n).unwrap());
    }
    assert_eq!(count(), 16);
    assert_ne!(database.content_id("fee").unwrap(), previous);
    assert!(!save(&database, 8).unwrap());
    assert!(save(&database, 24).unwrap());
    assert!(save(&database, 8).unwrap());
    assert_eq!(count(), 16);
}

#[test]
fn a_busy_lock_has_a_deadline_and_does_not_block_readers() {
    let (_root, _source, dir, db) = setup();
    save(&db, 1).unwrap();
    let original = db.content_id("fee").unwrap();
    let lock = fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join(".examples.lock"))
        .unwrap();
    lock.try_lock().unwrap();
    let start = Instant::now();
    assert_eq!(db.content_id("fee").unwrap(), original);
    assert!(matches!(save(&db, 2), Err(Error::Timeout(_))));
    assert!(start.elapsed() < Duration::from_secs(5));
    assert_eq!(db.content_id("fee").unwrap(), original);
    drop(lock);
    assert!(save(&db, 2).unwrap());
}

#[test]
fn require_a_separate_absolute_directory_outside_a_checkout() {
    let (root, source, _dir, _database) = setup();
    let refused = |dir: &Path| Database::open(&source, Edition::Rust2024, Some(dir)).is_err();
    assert!(refused(Path::new("relative")));
    assert!(refused(root.path()));
    assert!(refused(&root.path().canonicalize().unwrap()));
    let sibling = root.path().canonicalize().unwrap().join("new-examples");
    assert!(!refused(&sibling));
    assert!(!sibling.exists());
    assert!(refused(&root.path().join("other/../data")));
    assert!(refused(&source));
    for marker in ["Cargo.toml", ".git"] {
        let checkout = root.path().join(format!("project-{marker}"));
        fs::create_dir(&checkout).unwrap();
        fs::write(checkout.join(marker), "").unwrap();
        let inside = checkout.join("examples");
        assert!(refused(&inside));
        assert!(!inside.exists());
    }
}

#[cfg(unix)]
#[test]
fn links_shared_parents_and_readable_records_cannot_supply_or_redirect_cases() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let (root, source, dir, db) = setup();
    let other = root.path().join("other");
    fs::create_dir(&other).unwrap();
    let alias = root.path().join("alias");
    symlink(&other, &alias).unwrap();
    let refused = |p: &Path| Database::open(&source, Edition::Rust2024, Some(p)).is_err();
    assert!(refused(&alias));
    assert!(refused(&alias.join("examples")));
    fs::set_permissions(&other, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(refused(&other));
    fs::set_permissions(&other, fs::Permissions::from_mode(0o777)).unwrap();
    assert!(refused(&other.join("examples")));
    assert!(save(&db, 1).unwrap());
    let path = record(&dir);
    let bytes = fs::read(&path).unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(db.content_id("fee").is_err());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    let outside = root.path().join("private-copy");
    fs::hard_link(&path, &outside).unwrap();
    assert!(db.content_id("fee").is_err());
    assert!(save(&db, 2).is_err());
    fs::remove_file(&path).unwrap();
    symlink(&outside, &path).unwrap();
    assert!(db.content_id("fee").is_err());
    assert!(save(&db, 2).is_err());
    assert_eq!(fs::read(outside).unwrap(), bytes);
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert!(db.content_id("other").is_err());
}

#[test]
fn selecting_too_many_recorded_cases_is_an_error_before_execution() {
    let (_root, file, _dir, database) = setup();
    let mut source = String::new();
    for i in 0..9 {
        let name = format!("fee_{i}");
        source += &SOURCE.replace("fee(", &format!("{name}("));
        for n in 0..16 {
            let token = format!("v1-{n:02x}");
            assert!(database.save(&name, &token, &failure(n)).unwrap());
        }
    }
    fs::write(file, &source).unwrap();
    let (report, history) = database
        .run(&Tester::default(), &source, None, false)
        .unwrap();
    assert!(history.is_empty());
    assert_eq!(report.exit_code(), 3);
    assert!(
        report
            .error
            .unwrap()
            .to_string()
            .contains("128 private examples")
    );
    assert!(report.targets.iter().all(|t| t.methods[0].attempts == 0));
}
