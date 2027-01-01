//! Exercise actual generated programs. A cached one-case success must never
//! hide a failure discovered by a more thorough run on the same file.
#![cfg(any(unix, windows))]

use std::{
    fs,
    path::Path,
    time::{Duration, Instant},
};
use verificable::{
    Error,
    testing::{Edition, Status, Tester, corpus::examples::Database},
};

const BROKEN: &str = "pub fn fee(xs: &[u8]) -> u8 { xs[0] }";
const FIXED: &str = "pub fn fee(xs: &[u8]) -> u8 { xs.first().copied().unwrap_or(0) }";

fn local() -> Tester {
    let mut tester = Tester {
        cases: 40,
        seed: 42,
        ..Tester::default()
    };
    tester.verifier.reuse_dependencies = false;
    tester
}

fn open(file: &Path, directory: &Path) -> Database {
    Database::open(file, Edition::Rust2024, Some(directory))
        .unwrap()
        .unwrap()
}

#[test]
fn failures_survive_edits_and_passing_or_stale_replay_never_fills_the_quota() {
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("fee.rs");
    let directory = root.path().join("personal");
    fs::write(&source, BROKEN).unwrap();
    let db = open(&source, &directory);
    let tester = local();
    let run = |code, current: &str, sample: bool| {
        fs::write(&source, current).unwrap();
        let (report, summary) = db
            .run(&tester, current, sample.then_some("fee"), sample)
            .unwrap();
        assert_eq!(report.exit_code(), code, "{report:?}");
        (report.targets.into_iter().next().unwrap(), summary)
    };
    let (first, saved) = run(7, BROKEN, true);
    assert_eq!(saved.saved, 1);
    assert_eq!(first.failure.unwrap().replay, "v1-00");
    let id = db.content_id("fee").unwrap().unwrap();
    let (failed, same) = run(7, BROKEN, false);
    assert_eq!(same.same_failure, 1);
    assert_eq!(same.saved, 0);
    assert_eq!(failed.methods[0].attempts, 0);
    assert!(failed.failure.unwrap().reproduced);
    let (changed, different) = run(7, &BROKEN.replace("[0]", "[1]"), true);
    assert_eq!(different.different_failure, 1);
    assert_eq!(changed.failure.unwrap().replay, "v1-00");
    let (renamed, changed_input) = run(7, &BROKEN.replace("xs", "ys"), true);
    assert_eq!(changed_input.stale, 1);
    assert_eq!(renamed.methods[0].attempts, 0);
    assert!(renamed.failure.unwrap().reproduced);
    let unstable = r#"pub fn fee(xs: &[u8]) -> u8 { panic!("pid {}", std::process::id()) }"#;
    let (failed, history) = run(7, unstable, true);
    assert_eq!((history.different_failure, history.unreproduced), (1, 1));
    assert!(!failed.failure.unwrap().reproduced);
    assert_eq!(failed.methods[0].attempts, 0);
    let (fixed, passed) = run(6, FIXED, true);
    assert_eq!(passed.passed, 1);
    assert_eq!(fixed.methods[0].inputs, tester.cases as u64);
    let guarded = format!("#[hax_lib::requires(!xs.is_empty())] {BROKEN}");
    let (fresh, stale) = run(6, &guarded, true);
    assert_eq!((stale.stale, stale.passed), (1, 0));
    assert!(fresh.methods[0].inputs >= tester.cases as u64);
    let changed_shape = "pub fn fee(xs: &[u8], default: u8) -> u8 { default }";
    assert_eq!(run(6, changed_shape, true).1.stale, 1);
    assert_eq!(run(7, BROKEN, true).1.same_failure, 1);
    assert_eq!(db.content_id("fee").unwrap().unwrap(), id);
}

#[test]
fn a_changed_return_value_distinguishes_violations_of_the_same_contract() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fee.rs");
    let source = "#[hax_lib::ensures(|r| r == 0)] pub fn fee(x: u8) -> u8 { 1 }";
    fs::write(&file, source).unwrap();
    let db = open(&file, &root.path().join("personal"));
    let (report, saved) = db.run(&local(), source, Some("fee"), true).unwrap();
    assert_eq!(saved.saved, 1, "{report:?}");
    let first = report.targets[0].failure.as_ref().unwrap();
    let changed = source.replace("{ 1 }", "{ 2 }");
    fs::write(&file, &changed).unwrap();
    let history = db.prime(&local(), &changed, "fee", Instant::now()).unwrap();
    assert_eq!(history.summary.different_failure, 1);
    let next = &history.failures[0];
    assert_eq!(first.kind, next.kind);
    assert_eq!(first.message, next.message);
    assert_eq!(first.result.as_deref(), Some("1"));
    assert_eq!(next.result.as_deref(), Some("2"));
}

#[test]
fn custom_search_gets_each_confirmed_example_without_drawing_any_inputs() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fee.rs");
    let source = "pub fn fee(x: u32) -> u32 { assert!(x > 2); x }";
    fs::write(&file, source).unwrap();
    let db = open(&file, &root.path().join("db"));
    let tester = local();
    let empty = db.prime(&tester, source, "fee", Instant::now()).unwrap();
    assert_eq!(empty.report.exit_code(), 8);
    assert!(empty.summary.is_empty());
    for token in ["v1-01", "v1-02"] {
        let report = Tester {
            replay: Some(token.into()),
            ..tester.clone()
        }
        .sample(source, "fee")
        .unwrap();
        assert_eq!(report.exit_code(), 7);
        let failure = &report.json()["targets"][0]["failure"];
        assert!(empty.save(token, failure).unwrap());
        assert!(!db.save("fee", token, failure).unwrap());
    }
    assert!(empty.validate().is_err());
    let history = db.prime(&tester, source, "fee", Instant::now()).unwrap();
    history.validate().unwrap();
    assert_eq!(history.summary.same_failure, 2);
    assert_eq!(history.report.exit_code(), 7);
    assert_eq!(history.report.targets[0].methods[0].attempts, 0);
    let tokens: Vec<_> = history
        .failures
        .iter()
        .map(|f| {
            assert!(f.reproduced);
            f.replay.as_str()
        })
        .collect();
    assert_eq!(tokens, ["v1-02", "v1-01"]);
    let fixed = "pub fn fee(x: u32) -> u32 { x }";
    fs::write(&file, fixed).unwrap();
    let first = &history.report.json()["targets"][0]["failure"];
    assert!(history.save("v1-02", first).is_err());
    assert!(history.validate().is_err());
    let passing = db.prime(&tester, fixed, "fee", Instant::now()).unwrap();
    assert!(passing.failures.is_empty());
    assert_eq!(passing.summary.passed, 2);
    assert_eq!(passing.report.exit_code(), 8);
    assert_eq!(passing.report.targets[0].methods[0].inputs, 0);
}

#[test]
fn a_zero_argument_failure_has_a_real_empty_tape_and_an_unstable_message_is_not_saved() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("empty.rs");
    let source = r#"
        pub fn empty() { panic!("always") }
        pub fn changes(n: u8) { panic!("pid {}", std::process::id()) }
    "#;
    fs::write(&file, source).unwrap();
    let db = open(&file, &root.path().join("personal"));
    let (report, summary) = db.run(&local(), source, None, false).unwrap();
    assert_eq!(report.exit_code(), 7, "{report:?}");
    let first = report.targets[0].failure.as_ref().unwrap();
    assert_eq!(first.replay, "v1-");
    assert!(first.reproduced && first.input.is_empty());
    assert!(!report.targets[1].failure.as_ref().unwrap().reproduced);
    assert_eq!(
        (summary.saved, summary.unreproduced, summary.not_saved),
        (1, 1, 1)
    );
    assert!(db.content_id("changes").unwrap().is_none());
    let history = db.prime(&local(), source, "empty", Instant::now()).unwrap();
    assert_eq!(history.summary.same_failure, 1);
    assert!(history.failures[0].reproduced);
}

#[test]
fn a_concrete_call_is_sealed_once_and_history_cannot_override_a_proof_requirement() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("first.rs");
    let source = "pub fn first<T: Copy>(xs: &[T]) -> T { xs[0] }";
    fs::write(&file, source).unwrap();
    let db = open(&file, &root.path().join("personal"));
    let name = "first::<u8>";
    let (report, summary) = db.run(&local(), source, Some(name), true).unwrap();
    assert_eq!(summary.saved, 1, "{report:?}");
    let token = &report.targets[0].failure.as_ref().unwrap().replay;
    assert!(token.starts_with("g1-") && token.ends_with("-v1-00"));
    assert!(db.content_id("first::<u16>").unwrap().is_none());
    let history = db.prime(&local(), source, name, Instant::now()).unwrap();
    assert_eq!(&history.failures[0].replay, token);
    assert_eq!(
        &history.report.targets[0].failure.as_ref().unwrap().replay,
        token
    );
    let other = &report.json()["targets"][0]["failure"];
    assert!(db.save("first::<u16>", token, other).is_err());
    let check = "pub fn fee(n: u8) -> u8 { n + 1 }";
    fs::write(&file, check).unwrap();
    assert_eq!(
        db.run(&local(), check, Some("fee"), true).unwrap().1.saved,
        1
    );
    let (report, summary) = db.run(&local(), check, Some("fee"), false).unwrap();
    assert!(summary.is_empty());
    assert_eq!(report.targets[0].status, Status::ProofRequired);
}

#[test]
fn a_deadline_and_explicit_replay_never_turn_into_a_fresh_success() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("fee.rs");
    fs::write(&file, FIXED).unwrap();
    let db = open(&file, &root.path().join("db"));
    let mut tester = local();
    tester.verifier.timeout = Duration::ZERO;
    let (report, _) = db.run(&tester, FIXED, Some("fee"), true).unwrap();
    assert_eq!(report.exit_code(), 124);
    assert!(matches!(
        db.prime(&tester, FIXED, "fee", Instant::now()),
        Err(Error::Timeout(_))
    ));
    tester = local();
    tester.replay = Some("v1-00".into());
    assert!(db.run(&tester, FIXED, Some("fee"), true).is_err());
    assert!(db.content_id("fee").unwrap().is_none());
    assert!(
        db.run(&local(), BROKEN, Some("fee"), true)
            .unwrap()
            .0
            .error
            .is_some()
    );
}
