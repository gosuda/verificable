//! Replay a narrow domain, then widen it so that one new draw misses the
//! examples. The source, identity and v1 tapes are real throughout.
use std::{fs, path::Path, time::Duration};
use verificable::testing::{
    Kind, MethodStatus, Status, Tester, corpus::examples::Database, multiple::Objectives,
};

const NAME: &str = "f::<u32>";
const ORIGINAL: &str = r#"
fn f<T>(x:u8) {
    if x == 200 { panic!("a") }
    if x == 201 { panic!("b") }
    if x == 202 { panic!("c") }
    if x == 203 { panic!("d") }
}"#;

fn seed(file: &Path) -> (Tester, Database) {
    let tester = Tester {
        cases: 1,
        ..Tester::default()
    };
    fs::write(file, ORIGINAL).unwrap();
    let db = Database::open(file, tester.edition, Some(&file.with_extension("db")))
        .unwrap()
        .unwrap();
    let report = tester
        .sample_recorded(ORIGINAL, NAME, 4, &Objectives::default(), Some(&db))
        .unwrap();
    assert_eq!(report.examples.saved, 4, "{report:?}");
    (tester, db)
}

#[test]
fn use_current_columns_and_keep_fresh_reductions_first_under_one_limit() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("f.rs");
    let (tester, db) = seed(&file);
    // Two locations with identical messages, one with changing messages.
    let source = r#"fn f<T>(x:u32) {
        if x==210-10 { panic!("same") } if x==211-10 { panic!("same") }
        if x==212-10 || x==213-10 { panic!("shared {x}") }
    }"#;
    fs::write(&file, source).unwrap();
    let objectives = Objectives {
        labels: vec![("all".into(), "true".into())],
        target: Some("x".into()),
        ..Objectives::default()
    };
    let fresh = tester
        .sample_with_objectives(source, NAME, 4, &objectives)
        .unwrap();
    assert_eq!(fresh.exit_code(), 6, "{fresh:?}");
    let all = tester
        .sample_recorded(source, NAME, 4, &objectives, Some(&db))
        .unwrap();
    assert_eq!(all.exit_code(), 7, "{all:?}");
    assert!(all.from_example);
    assert_eq!(all.examples.different_failure, 4);
    assert_eq!(all.targets[0].methods[0].inputs, 1);
    let target = &all.json()["targets"][0];
    assert_eq!(target["distribution"]["inputs"], 1);
    assert_eq!(target["search"], fresh.json()["targets"][0]["search"]);
    let inputs: Vec<_> = all.failures.iter().map(|f| f.input[0].1.as_str()).collect();
    assert_eq!(inputs, ["203", "201", "200"]);
    assert_eq!(all.failures[1].message, all.failures[2].message);
    assert!(all.failures.iter().all(|f| !f.shrunk && f.reproduced));

    let edited = r#"fn f<T>(x:u32) {
        if x==210-10 { panic!("other") }
        panic!("common {x}")
    }"#;
    fs::write(&file, edited).unwrap();
    let mixed = tester
        .sample_recorded(edited, NAME, 2, &objectives, Some(&db))
        .unwrap();
    assert_eq!(mixed.exit_code(), 7, "{mixed:?}");
    assert!(!mixed.from_example);
    assert_eq!(mixed.examples.saved, 1);
    let [first, other] = mixed.failures.as_slice() else {
        panic!("{mixed:?}")
    };
    assert!(first.shrunk && !other.shrunk);
    assert_eq!(first.input[0].1, "0");
    assert_eq!(other.input[0].1, "200");
    assert_eq!(
        mixed.targets[0].failure.as_ref().unwrap().replay,
        first.replay
    );
    for failure in &mixed.failures {
        let replay = Tester {
            replay: Some(failure.replay.clone()),
            ..tester.clone()
        };
        let repeated = replay.sample(edited, NAME).unwrap();
        let actual = repeated.targets[0].failure.as_ref().unwrap();
        assert_eq!(actual.replay, failure.replay);
        assert_eq!(actual.input, failure.input);
        assert_eq!(actual.message, failure.message);
    }
    let one = tester
        .sample_recorded(edited, NAME, 1, &objectives, Some(&db))
        .unwrap();
    assert_eq!(one.failures.len(), 1);
    assert_eq!(one.failures[0].replay, first.replay);
}

#[test]
fn missing_locations_and_changing_results_alone_leave_the_search_incomplete() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("f.rs");
    let (mut tester, db) = seed(&file);
    let source = r#"#[hax_lib::ensures(|r| r == 0)]
    fn f<T>(x: u32) -> u32 {
        if x == 210-10 { std::panic::resume_unwind(Box::new(x)) }
        if x == 211-10 { return std::process::id() }
        0
    }"#;
    fs::write(&file, source).unwrap();
    let objectives = Objectives {
        target: Some("x".into()),
        ..Objectives::default()
    };
    let many = tester
        .sample_recorded(source, NAME, 1, &objectives, Some(&db))
        .unwrap();
    assert_eq!(many.exit_code(), 8, "{many:?}");
    assert_eq!(many.examples.unreproduced, 2);
    assert_eq!(many.examples.passed, 2);
    assert_eq!(many.score.as_ref().unwrap().scored, 1);
    assert!(many.targets[0].failure.is_none() && many.failures.is_empty());
    assert_eq!(many.unconfirmed.len(), 1);
    assert_eq!(many.unconfirmed[0].kind, Kind::FunctionPanicked);
    assert_eq!(many.unstable.len(), 1);
    assert_eq!(many.unstable[0].kind, Kind::EnsuresViolated);
    assert!(many.unstable[0].result.is_some());
    for row in many.unconfirmed.iter().chain(&many.unstable) {
        assert!(!row.reproduced && !row.shrunk && row.replay.starts_with("g1-"));
    }
    let prime = db
        .prime(&tester, source, NAME, std::time::Instant::now())
        .unwrap();
    assert_eq!(prime.report.exit_code(), 8);
    assert!(prime.report.targets[0].failure.is_none());
    assert_eq!(prime.failures.len(), 2);
    assert!(prime.failures.iter().all(|row| !row.reproduced));
    let (ordinary, _) = db.run(&tester, source, Some(NAME), true).unwrap();
    assert_eq!(ordinary.exit_code(), 7);
    assert_eq!(ordinary.targets[0].methods[0].attempts, 0);

    tester.verifier.timeout = Duration::ZERO;
    let timed_out = tester
        .sample_recorded(source, NAME, 1, &objectives, Some(&db))
        .unwrap();
    assert_eq!(timed_out.exit_code(), 124);
    assert_eq!(timed_out.targets[0].status, Status::TimedOut);
    assert_eq!(
        timed_out.targets[0].methods[0].status,
        MethodStatus::TimedOut
    );
    assert!(timed_out.failures.is_empty() && timed_out.examples.is_empty());
}

#[test]
fn the_replay_limit_counts_only_confirmations_and_an_error_keeps_each_category() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("f.rs");
    let (tester, db) = seed(&file);
    // Newest first. Only the fourth replay lacks a terminal event.
    let source = r#"fn f<T>(x: u32) {
        if x == 213-10 { std::panic::resume_unwind(Box::new(x)) }
        if x == 212-10 { panic!("pid {}", std::process::id()) }
        if x == 211-10 { panic!("stable") }
        if x == 210-10 { std::process::exit(0) }
    }"#;
    fs::write(&file, source).unwrap();
    for (limit, code, draws) in [(1, 7, 1), (2, 3, 0)] {
        let report = tester
            .sample_recorded(source, NAME, limit, &Objectives::default(), Some(&db))
            .unwrap();
        assert_eq!(report.exit_code(), code, "{report:?}");
        assert_eq!(report.examples.replayed, 3);
        assert_eq!(report.examples.unreproduced, 2);
        assert_eq!(report.targets[0].methods[0].inputs, draws);
        assert_eq!(report.targets[0].methods[0].attempts, draws);
        assert!(report.from_example);
        assert_eq!(report.failures.len(), 1);
        assert_eq!(report.failures[0].input[0].1, "201");
        assert!(report.failures[0].reproduced);
        let target = &report.json()["targets"][0];
        assert_eq!(target["failure"], target["failures"][0]);
        assert_eq!(report.unstable.len(), 1);
        assert_eq!(report.unstable[0].input[0].1, "202");
        assert_eq!(report.unconfirmed.len(), 1);
        assert_eq!(report.unconfirmed[0].input[0].1, "203");
        assert!(!report.unstable[0].reproduced && !report.unconfirmed[0].reproduced);
    }
}

#[test]
fn an_unstable_input_does_not_hide_a_different_confirmed_input_at_its_site() {
    let root = tempfile::tempdir().unwrap();
    let file = root.path().join("f.rs");
    let (tester, db) = seed(&file);
    let source = r#"fn f<T>(x: u32) {
        let value = if x == 212-10 { 0 } else { std::process::id() };
        panic!("value {value}")
    }"#;
    fs::write(&file, source).unwrap();
    let report = tester
        .sample_recorded(source, NAME, 1, &Objectives::default(), Some(&db))
        .unwrap();
    assert_eq!(report.exit_code(), 7, "{report:?}");
    assert_eq!(report.examples.replayed, 2);
    assert_eq!(report.examples.unreproduced, 1);
    assert!(report.from_example);
    assert_eq!(report.failures.len(), 1);
    assert_eq!(report.failures[0].input[0].1, "202");
    assert_eq!(report.unstable.len(), 1);
    assert_ne!(report.unstable[0].replay, report.failures[0].replay);
}
