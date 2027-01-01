//! Use a separate process so selecting the automatic examples and results
//! directories never changes the environment of parallel tests.
#![cfg(unix)]

use std::{env, fs, os::unix::fs::PermissionsExt, process::Command};
use verificable::{
    incremental::{self, Mode},
    testing::{Edition, Tester, corpus::examples::Database},
};

#[test]
fn replays_precede_cache_hits_and_only_the_changed_target_gets_a_new_key() {
    const CHILD: &str = "VERIFICABLE_EXAMPLES_CACHE_TEST";
    if env::var_os(CHILD).is_none() {
        let root = tempfile::tempdir().unwrap();
        let base = root.path().join("cache");
        let child = |mode: &str| {
            let result = Command::new(env::current_exe().unwrap())
                .env(CHILD, mode)
                .env("XDG_CACHE_HOME", &base)
                .env("VERIFICABLE_INCREMENTAL_DIR", root.path().join("results"))
                .env_remove("VERIFICABLE_INCREMENTAL")
                .args([
                    "--exact",
                    "replays_precede_cache_hits_and_only_the_changed_target_gets_a_new_key",
                    "--nocapture",
                ])
                .output()
                .unwrap();
            assert!(result.status.success(), "{result:?}");
        };
        child("private");
        assert!(base.join("verificable/examples/v1").is_dir());
        // The parent alone has authority to edit its own temporary fixture.
        fs::set_permissions(&base, fs::Permissions::from_mode(0o777)).unwrap();
        child("refuse");
        fs::set_permissions(&base, fs::Permissions::from_mode(0o700)).unwrap();
        fs::write(base.join(".git"), "").unwrap();
        child("refuse");
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fees.rs");
    let broken = "pub fn fee(x: u32) -> u32 { assert!(x != 777777); x }
                  pub fn unrelated(x: i8) -> i8 { x }";
    let fixed = broken.replace("assert!(x != 777777);", "let _ = x.wrapping_add(777777);");
    fs::write(&file, broken).unwrap();
    let database = Database::open(&file, Edition::Rust2024, None).unwrap();
    if env::var(CHILD).unwrap() == "refuse" {
        assert!(database.is_none());
        return;
    }
    let db = database.unwrap();
    let tiny = Tester {
        seed: 42,
        cases: 1,
        ..Tester::default()
    };
    let run = |source: &str, cases, code| {
        fs::write(&file, source).unwrap();
        let tester = Tester {
            cases,
            ..tiny.clone()
        };
        let ((report, history), counts) = incremental::run(Mode::Reuse, || {
            db.run(&tester, source, None, false).unwrap()
        });
        assert_eq!(report.exit_code(), code, "{report:?}");
        (report, history, counts)
    };

    let (_, empty, cold) = run(broken, 1, 6);
    assert!(empty.is_empty());
    assert_eq!(cold.stored, 2);
    assert_eq!(run(broken, 1, 6).2.reused, 2);
    assert_eq!(run(&fixed, 1, 6).2.reused, 1);
    assert!(db.content_id("fee").unwrap().is_none());

    let (first, saved, _) = run(broken, 1_000, 7);
    assert_eq!(saved.saved, 1);
    assert_eq!(
        first.json()["targets"][0]["failure"]["input"]["x"],
        "777777"
    );
    let (again, history, counts) = run(broken, 1, 7);
    assert_eq!(history.same_failure, 1);
    assert_eq!(again.targets[0].methods[0].attempts, 0);
    assert_eq!((counts.executed, counts.reused, counts.stored), (1, 1, 0));

    // Bypassing the private database still sees the original one-case hit.
    let (control, counts) = incremental::run(Mode::Reuse, || tiny.test(broken, None).unwrap());
    assert_eq!(control.exit_code(), 6);
    assert_eq!(counts.reused, 2);

    // The old green result for this exact fix predates the new example.
    let (checked, history, counts) = run(&fixed, 1, 6);
    assert_eq!(history.passed, 1);
    assert_eq!(checked.targets[0].methods[0].inputs, 1);
    assert_eq!((counts.executed, counts.reused, counts.stored), (1, 1, 1));
    let (_, history, counts) = run(&fixed, 1, 6);
    assert_eq!(history.passed, 1);
    assert_eq!(counts.reused, 2);
    assert!(db.content_id("unrelated").unwrap().is_none());
    assert_eq!(fs::read_dir(root.path()).unwrap().count(), 1);
}
