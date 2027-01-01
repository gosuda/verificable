//! Exercise the same generated Rust and v1 recordings as a direct file test.
#[cfg(any(unix, windows))]
#[path = "multiple/recorded.rs"]
mod recorded;

use serde_json::json;
use verificable::{
    Error,
    incremental::{Mode, run},
    testing::{Generation, Kind, MethodStatus, Status, Tester},
};

// Both panics have the same line and message format. Neither the text nor
// the line alone identifies the failing expression.
const THREE: &str = r#"
#[hax_lib::ensures(|result| result == x)]
pub fn classify(x: u8) -> u8 {
    if x < 4 { panic!("bad item {x}") } if x < 7 { panic!("bad item {x}") }
    x.wrapping_add(1)
}
"#;

#[test]
fn each_site_has_its_own_witness_and_ordinary_replay() {
    let tester = Tester::default();
    let many = tester.sample_many(THREE, "classify", 3).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    let target = &many.targets[0];
    assert_eq!(target.status, Status::Failed);
    assert_eq!(target.methods[0].inputs, 8);
    assert_eq!(target.methods[0].attempts, 8);
    assert!(!target.methods[0].exhaustive);
    let value = many.json();
    let first = &value["targets"][0]["failure"];
    let failures = value["targets"][0]["failures"].as_array().unwrap();
    assert_eq!(many.limit, 3);
    assert_eq!(value["max_failures"], 3);
    assert_eq!(many.failures.len(), 3);
    assert_eq!(failures.len(), 3);
    assert_eq!(first, &failures[0]);
    let text = many.text("my file.rs");
    assert_eq!(text.matches("  failure ").count(), 3, "{text}");
    assert_eq!(text.matches("    replay: ").count(), 3, "{text}");
    for (i, (kind, x)) in [
        (Kind::FunctionPanicked, "0"),
        (Kind::FunctionPanicked, "4"),
        (Kind::EnsuresViolated, "7"),
    ]
    .into_iter()
    .enumerate()
    {
        let failure = &many.failures[i];
        assert_eq!(failure.kind, kind);
        assert_eq!(failures[i]["input"], json!({"x": x}));
        assert!(failure.reproduced && failure.shrunk);
        assert!(failure.replay.starts_with("v1-"));
        assert!(text.contains(&format!("--replay {} -- 'my file.rs'", failure.replay)));
        let replayed = Tester {
            replay: Some(failure.replay.clone()),
            ..tester.clone()
        }
        .sample(THREE, "classify")
        .unwrap();
        assert_eq!(replayed.exit_code(), 7);
        let replayed = &replayed.json()["targets"][0]["failure"];
        for key in ["kind", "message", "input", "result", "replay", "reproduced"] {
            assert_eq!(replayed[key], failures[i][key], "{key}");
        }
    }
    let single = tester.sample(THREE, "classify").unwrap();
    assert_eq!(&single.json()["targets"][0]["failure"], first);
    assert!(single.json()["targets"][0].get("failures").is_none());
    assert_eq!(single.text("my file.rs").matches("    replay: ").count(), 1);
}

#[test]
fn changing_panic_values_count_once_and_exhaustion_is_real() {
    let source = r#"fn bad(x: u8) { panic!("value = {x}") }"#;
    let tester = Tester::default();
    let many = tester.sample_many(source, "bad", 16).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.failures.len(), 1);
    let method = &many.targets[0].methods[0];
    assert_eq!(method.inputs, 256);
    assert_eq!(method.attempts, 256);
    assert!(method.exhaustive);
    let one = tester.sample_many(source, "bad", 1).unwrap();
    assert_eq!(one.targets[0].methods[0].inputs, 1);
    assert_eq!(one.failures.len(), 1);
    assert!(!one.targets[0].methods[0].exhaustive);
}

#[test]
fn related_arguments_shrink_without_changing_panic_sites() {
    let source = r#"
#[hax_lib::requires(a > 0 && b > 0 && a <= 9999 && b <= 9999 && a + b == 10000)]
fn split(a: u64, b: u64) {
    if a < 2718 { panic!("low") }
    if a >= 8801 { panic!("high") }
}"#;
    let tester = Tester {
        cases: 32,
        seed: 49,
        ..Tester::default()
    };
    let many = tester.sample_many(source, "split", 3).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.failures.len(), 2);
    let target = &many.targets[0];
    assert_eq!(target.generation, Some(Generation::Direct));
    let method = &target.methods[0];
    assert_eq!(method.inputs, 32);
    assert!(method.guided > 0);
    assert_eq!(
        method.attempts,
        method.inputs + method.filtered + method.duplicates
    );
    let value = many.json();
    let failures = &value["targets"][0]["failures"];
    assert_eq!(failures[0]["input"], json!({"a":"1","b":"9999"}));
    assert_eq!(failures[1]["input"], json!({"a":"8801","b":"1199"}));
    assert_eq!(
        value,
        tester.sample_many(source, "split", 3).unwrap().json()
    );
}

#[test]
fn passing_and_filtered_runs_cannot_become_counterexamples_or_cached_results() {
    let tester = Tester::default();
    let source = "#[hax_lib::requires(x)] fn ok(x: bool) { assert!(x); }";
    let (many, summary) = run(Mode::Reuse, || tester.sample_many(source, "ok", 2).unwrap());
    assert_eq!(many.exit_code(), 6, "{many:?}");
    assert_eq!(
        (
            summary.reused,
            summary.executed,
            summary.stored,
            summary.bypassed
        ),
        (0, 0, 0, 1)
    );
    let target = &many.targets[0];
    assert_eq!(target.generation, Some(Generation::Filter));
    assert_eq!(target.methods[0].filtered, 1);
    assert!(many.failures.is_empty());
    assert!(target.failure.is_none());
    let none = tester
        .sample_many(
            "#[hax_lib::requires(false)] fn bad(x: bool) { panic!() }",
            "bad",
            2,
        )
        .unwrap();
    assert_eq!(none.exit_code(), 8, "{none:?}");
    assert_eq!(none.targets[0].methods[0].status, MethodStatus::Missing);
    assert!(none.failures.is_empty());
}

#[test]
fn changes_in_isolation_do_not_confirm_a_failure() {
    let source = r#"fn bad(x: bool) { panic!("process {}", std::process::id()) }"#;
    let many = Tester::default().sample_many(source, "bad", 2).unwrap();
    assert_eq!(many.exit_code(), 8, "{many:?}");
    assert_eq!(many.targets[0].status, Status::Incomplete);
    assert!(many.failures.is_empty());
    assert!(many.targets[0].failure.is_none());
    assert_eq!(many.unstable.len(), 1);
    assert!(!many.unstable[0].reproduced);
}

#[test]
fn invalid_requests_do_not_start_any_program() {
    let source = "fn f(x: u8) {}";
    let tester = Tester::default();
    for limit in [0, 17, usize::MAX] {
        assert!(matches!(
            tester.sample_many(source, "f", limit),
            Err(Error::Input(_))
        ));
    }
    for tester in [
        Tester {
            prove: true,
            ..Tester::default()
        },
        Tester {
            coverage: true,
            ..Tester::default()
        },
        Tester {
            replay: Some("v1-00".to_owned()),
            ..Tester::default()
        },
        Tester {
            cases: 0,
            ..Tester::default()
        },
    ] {
        assert!(matches!(
            tester.sample_many(source, "f", 2),
            Err(Error::Input(_))
        ));
    }
    for source in ["async fn f(x: u8) {}", "unsafe fn f(x: u8) {}"] {
        assert!(matches!(
            tester.sample_many(source, "f", 2),
            Err(Error::Input(_))
        ));
    }
}

#[test]
fn precondition_postcondition_and_body_failures_have_separate_causes() {
    let source = r#"
#[hax_lib::requires(16 / x > 0 && x != 1)]
#[hax_lib::ensures(|result| 10 / (x - 2) == result)]
fn guarded(x: u8) -> u8 {
    if x == 3 { panic!("body") }
    64
}
"#;
    let many = Tester::default().sample_many(source, "guarded", 5).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    let method = &many.targets[0].methods[0];
    assert_eq!(method.attempts, 256);
    assert_eq!(method.inputs, 15);
    assert_eq!(method.filtered, 240);
    assert!(method.exhaustive);
    assert_eq!(many.failures.len(), 4);
    for (failure, (kind, input)) in many.failures.iter().zip([
        (Kind::RequiresPanicked, "0"),
        (Kind::EnsuresPanicked, "2"),
        (Kind::FunctionPanicked, "3"),
        (Kind::EnsuresViolated, "4"),
    ]) {
        assert_eq!(failure.kind, kind);
        assert_eq!(failure.input[0].1, input);
        assert!(failure.shrunk && failure.reproduced);
    }
}

#[test]
fn the_limit_is_on_confirmed_causes_and_not_distinct_messages() {
    let branches: String = (1..=17)
        .map(|i| format!(r#"if x == {i} {{ panic!("same") }} "#))
        .collect();
    let source = format!(
        r#"fn bad(x: u8) {{ if x == 0 {{ panic!("{{}}", std::process::id()) }} {branches} }}"#
    );
    let many = Tester::default().sample_many(&source, "bad", 16).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.unstable.len(), 1);
    assert_eq!(many.failures.len(), 16);
    assert_eq!(many.targets[0].methods[0].attempts, 17);
    for (i, failure) in many.failures.iter().enumerate() {
        assert_eq!(failure.input[0].1, (i + 1).to_string());
        assert!(failure.shrunk && failure.reproduced);
    }
}

#[test]
fn stopping_at_the_limit_does_not_claim_the_attempt_budget_ran_out() {
    let source = r#"#[hax_lib::requires(x > 0)] fn bad(x: u64) { panic!("bad {x}") }"#;
    let many = Tester::default().sample_many(source, "bad", 1).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    let run = &many.targets[0].methods[0];
    assert_eq!(run.inputs, 1);
    assert_eq!(run.guided, 1);
    assert!(run.reason.is_none());
}

#[test]
fn confirmation_cannot_switch_panic_columns_even_with_identical_messages() {
    let source = r#"
fn bad(x: bool) {
    if x { panic!("stable") }
    if std::env::args().any(|a| a == "confirm") { panic!("same") } else { panic!("same") }
}"#;
    let many = Tester::default().sample_many(source, "bad", 1).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.unstable.len(), 1);
    assert_eq!(many.unstable[0].input[0].1, "false");
    assert_eq!(many.failures.len(), 1);
    assert_eq!(many.failures[0].input[0].1, "true");
    assert!(many.failures[0].message.contains("stable"));
    let target = &many.json()["targets"][0];
    assert_eq!(target["failure"], target["failures"][0]);
    assert_eq!(target["unstable"][0]["reproduced"], false);
}

#[test]
fn an_unwind_without_a_location_is_unconfirmed() {
    let source = r#"fn bad(x: bool) { std::panic::resume_unwind(Box::new(x)) }"#;
    let many = Tester::default().sample_many(source, "bad", 2).unwrap();
    assert_eq!(many.exit_code(), 8, "{many:?}");
    assert_eq!(many.unconfirmed.len(), 1);
    assert!(many.unstable.is_empty());
    assert!(many.failures.is_empty());
    assert!(many.targets[0].failure.is_none());
}

#[test]
fn a_timeout_keeps_earlier_confirmations_and_never_adds_a_counterexample() {
    let source = r#"
fn slow(x: bool) {
    if !x { panic!("first") }
    std::thread::sleep(std::time::Duration::from_secs(20));
}"#;
    let mut tester = Tester::default();
    let many = tester.sample_many(source, "slow", 2).unwrap();
    assert_eq!(many.exit_code(), 124, "{many:?}");
    assert_eq!(many.targets[0].status, Status::TimedOut);
    assert_eq!(many.targets[0].methods[0].status, MethodStatus::TimedOut);
    assert_eq!(many.failures.len(), 1);
    assert_eq!(many.failures[0].input[0].1, "false");
    assert_eq!(many.failures[0].kind, Kind::FunctionPanicked);
    assert_eq!(many.json()["targets"][0]["failure"]["reproduced"], true);
    tester.verifier.timeout = std::time::Duration::ZERO;
    let none = tester.sample_many(source, "slow", 2).unwrap();
    assert_eq!(none.exit_code(), 124);
    assert!(none.failures.is_empty());
    assert!(none.targets[0].failure.is_none());
}

#[test]
fn an_early_exit_without_a_terminal_event_cannot_pass() {
    let source = "fn lost(x: u8) { std::process::exit(0); }";
    let many = Tester::default().sample_many(source, "lost", 3).unwrap();
    assert_eq!(many.exit_code(), 3, "{many:?}");
    assert!(many.failures.is_empty());
    assert!(matches!(many.error, Some(Error::Evidence(_))));
}

#[test]
fn all_generic_recordings_belong_to_the_selected_instantiation() {
    let source = r#"
fn generic<T: Default + PartialEq>(x: T) {
    if x == T::default() { panic!("default") }
    panic!("other")
}"#;
    let name = "generic::<u8>";
    let mut tester = Tester::default();
    let many = tester.sample_many(source, name, 2).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.failures.len(), 2);
    assert_eq!(
        many.text("g.rs")
            .matches("--function 'generic::<u8>'")
            .count(),
        2
    );
    for failure in &many.failures {
        assert!(failure.replay.starts_with("g1-"));
        tester.replay = Some(failure.replay.clone());
        let replay = tester.sample(source, name).unwrap();
        assert_eq!(
            replay.targets[0].failure.as_ref().unwrap().input,
            failure.input
        );
        assert!(tester.sample(source, "generic::<u16>").is_err());
    }
}

#[test]
fn each_witness_is_an_independent_format_one_corpus_entry() {
    use std::{fs, process::Command};
    use verificable::testing::{Edition, corpus};

    let many = Tester::default().sample_many(THREE, "classify", 3).unwrap();
    let root = tempfile::tempdir().unwrap();
    let source = root.path().join("input.rs");
    let directory = root.path().join("cases");
    let target = corpus::file("input.rs", "classify", Edition::Rust2024);
    let mut value = many.json();
    for i in 0..3 {
        value["targets"][0]["failure"] = value["targets"][0]["failures"][i].clone();
        assert!(target.save(&directory, &value.to_string()).unwrap().created);
    }
    let check = |code, outcome| {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(root.path())
            .args([
                "verificable",
                "corpus",
                "run",
                "--dir",
                "cases",
                "--file",
                "input.rs",
                "--function",
                "classify",
                "--json",
            ])
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        let cases = result["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 3);
        assert!(
            cases.iter().all(|case| case["outcome"] == outcome),
            "{result}"
        );
    };
    fs::write(&source, THREE).unwrap();
    check(7, "same_failure");
    fs::write(
        &source,
        "#[hax_lib::ensures(|result| result == x)] pub fn classify(x: u8) -> u8 { x }",
    )
    .unwrap();
    check(6, "passed");
}

#[test]
fn a_narrow_nonexhaustive_domain_has_the_ordinary_attempt_budget() {
    let source = "#[hax_lib::requires(x == 100)] fn keep(x: u64) -> u64 { x }";
    let tester = Tester {
        cases: 3,
        seed: 37,
        ..Tester::default()
    };
    let many = tester.sample_many(source, "keep", 4).unwrap();
    assert_eq!(many.exit_code(), 8, "{many:?}");
    let run = &many.targets[0].methods[0];
    assert!(!run.exhaustive);
    assert_eq!(run.inputs, 1);
    assert_eq!(run.attempts, 60);
    assert!(run.duplicates > 0);
    assert_eq!(
        many.report.json(),
        tester.sample(source, "keep").unwrap().json()
    );
}

#[test]
fn a_proof_candidate_can_be_sampled_but_never_verified_by_multiple_failures() {
    use verificable::testing::Edition;

    let source = "#[hax_lib::ensures(|r| r == x)] pub fn bump(x: u8) -> u8 { x + 1 }";
    let tester = Tester {
        edition: Edition::Rust2021,
        ..Tester::default()
    };
    assert_eq!(
        tester.plan(source, Some("bump")).unwrap().targets[0].status,
        Status::ProofRequired
    );
    let many = tester.sample_many(source, "bump", 2).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.failures.len(), 2);
    assert_eq!(many.failures[0].kind, Kind::EnsuresViolated);
    assert_eq!(many.failures[1].kind, Kind::FunctionPanicked);
    assert_eq!(many.failures[1].input[0].1, "255");
    assert_eq!(many.json()["verified"], false);
    assert!(!many.file_verified);
    assert_eq!(
        many.text("file.rs")
            .matches(" --pbt --edition 2021 --function bump --replay ")
            .count(),
        2
    );
}

#[test]
fn a_caught_panic_does_not_merge_sites_or_change_v1_messages() {
    let source = r#"
fn nested(x: bool) {
    let _ = std::panic::catch_unwind(|| panic!("caught"));
    if x { panic!("outer right") }
    panic!("outer left")
}"#;
    let many = Tester::default().sample_many(source, "nested", 2).unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.failures.len(), 2);
    for failure in &many.failures {
        let replay = Tester {
            replay: Some(failure.replay.clone()),
            ..Tester::default()
        }
        .sample(source, "nested")
        .unwrap();
        let repeated = replay.targets[0].failure.as_ref().unwrap();
        assert_eq!(repeated.message, failure.message);
        assert_eq!(repeated.input, failure.input);
    }
}

#[test]
fn confirmation_needs_more_than_a_successful_exit() {
    let source = r#"
fn lost(x: bool) {
    if std::env::args().any(|a| a == "confirm") { std::process::exit(0); }
    panic!("bad")
}"#;
    let many = Tester::default().sample_many(source, "lost", 1).unwrap();
    assert_eq!(many.exit_code(), 3, "{many:?}");
    assert!(matches!(many.error, Some(Error::Evidence(_))));
    assert!(many.failures.is_empty());
    assert!(many.unstable.is_empty());
    assert_eq!(many.unconfirmed.len(), 1);
    assert!(!many.unconfirmed[0].reproduced);
    assert!(many.targets[0].failure.is_none());
    assert_eq!(many.targets[0].methods[0].attempts, 1);
    assert_eq!(many.json()["targets"][0]["unconfirmed"][0]["shrunk"], false);
}
