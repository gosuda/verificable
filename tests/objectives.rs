//! Counters belong to original, admitted inputs. Replays, reductions,
//! precondition panics, filtered and duplicate inputs have no labels.
use serde_json::{Value, json};
use std::{fs, process::Command};
use verificable::testing::{Tester, multiple::Objectives};

const SOURCE: &str = include_str!("objectives/inputs.rs");

fn check(name: &str, flags: &[&str], exit: i32) -> Value {
    run(SOURCE, name, flags, exit)
}

fn run(source: &str, name: &str, flags: &[&str], exit: i32) -> Value {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("unit.rs");
    fs::write(&file, source).unwrap();
    let result = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args([
            "verificable",
            "test",
            "--json",
            "--pbt",
            "--seed",
            "42",
            "--cases",
            "32",
            "--function",
            name,
        ])
        .args(flags)
        .arg(&file)
        .env("CI", "1")
        .env("VERIFICABLE_INCREMENTAL", "on")
        .output()
        .unwrap();
    assert_eq!(result.status.code(), Some(exit), "{result:?}");
    let value: Value = serde_json::from_slice(&result.stdout).unwrap();
    assert_eq!(value["exit_code"], exit, "{value}");
    assert_eq!(value["verified"], false);
    assert_ne!(value["file_verified"], true);
    value
}

#[test]
fn enabling_measurement_never_changes_the_function_used_in_a_contract() {
    let input = r"
struct S { target: bool }
fn observations() -> S { S { target: false } }
#[hax_lib::ensures(|r| r == observations().target)]
pub fn f(x: u8) -> bool { true }
";
    let plain = run(input, "f", &[], 7);
    let first = &plain["targets"][0]["failure"];
    assert_eq!(first["kind"], "ensures_violated");
    for flags in [["--target", "x"], ["--classify", "small=x<3"]] {
        let measured = run(input, "f", &flags, 7);
        let failure = &measured["targets"][0]["failure"];
        for key in ["kind", "input", "result", "replay", "reproduced"] {
            assert_eq!(failure[key], first[key], "{key}");
        }
    }
}

#[test]
fn a_shadowed_primitive_cannot_turn_u128_max_into_a_negative_score() {
    let input = r"
type i32 = u128;
#[hax_lib::requires(x == u128::MAX)]
pub fn f(x: i32) {}
";
    let invalid = run(
        input,
        "f",
        &[
            "--classify",
            "negative=x<0",
            "--cover",
            "negative:1",
            "--target",
            "x",
        ],
        2,
    );
    assert!(
        invalid["error"]["message"]
            .as_str()
            .unwrap()
            .contains("unshadowed")
    );
    assert!(invalid["targets"].as_array().unwrap().is_empty());
}

#[test]
fn exhaustive_inputs_preserve_exact_counts_even_when_steering_is_requested() {
    let flags = [
        "--classify",
        "even=x % 2 == 0",
        "--classify",
        "last=x == 255",
        "--cover",
        "last:1",
        "--cover",
        "even:1/3",
        "--target",
        "x",
    ];
    let report = check("next", &flags, 6);
    assert_eq!(report["incremental"]["reused"], 0);
    let target = &report["targets"][0];
    let dist = &target["distribution"];
    assert_eq!(dist["status"], "passed");
    assert_eq!(dist["mode"], "exhaustive");
    assert_eq!(dist["attempts"], 256);
    assert_eq!(dist["filtered"], 1);
    assert_eq!(dist["inputs"], 255);
    assert_eq!(dist["confidence"], Value::Null);
    assert_eq!(dist["labels"][0]["fraction"], json!([127, 255]));
    assert_eq!(dist["labels"][1]["count"], 1);
    let search = &target["search"];
    assert_eq!(search["proposals"], 0);
    assert_eq!(search["scored"], 255);
    assert_eq!(search["best"]["score"], "255");
    let replay = search["best"]["replay"].as_str().unwrap();
    let repeated = check("next", &["--replay", replay], 8);
    assert_eq!(repeated["targets"][0]["methods"][0]["inputs"], 1);
    assert!(repeated["targets"][0].get("distribution").is_none());
}

#[test]
fn missing_and_undefined_conditions_cannot_pass() {
    let report = check(
        "next",
        &["--classify", "missing=x==0", "--cover", "missing:1"],
        8,
    );
    assert_eq!(report["targets"][0]["distribution"]["status"], "unmet");
    assert_eq!(
        report["targets"][0]["distribution"]["labels"][0]["count"],
        0
    );
    let report = check(
        "load",
        &["--target", "1/(x-x)", "--classify", "bad=1/(x-x)>0"],
        8,
    );
    let target = &report["targets"][0];
    assert_eq!(target["distribution"]["status"], "incomplete");
    assert_eq!(target["distribution"]["undefined"], 32);
    assert_eq!(target["search"]["undefined"], 32);
    assert_eq!(target["search"]["best"], Value::Null);
    assert_eq!(target["search"]["proposals"], 0);
}

#[test]
fn ordinary_and_targeted_attempts_share_one_budget() {
    let flags = ["--classify", "nonzero=x!=0 && 1/x>=0", "--target", "x+y"];
    let one = check("load", &flags, 6);
    let two = check("load", &flags, 6);
    assert_eq!(one["targets"], two["targets"]);
    let target = &one["targets"][0];
    let dist = &target["distribution"];
    assert_eq!(dist["mode"], "observed");
    assert_eq!(dist["undefined"], 0);
    assert_eq!(dist["inputs"], 32);
    let attempts = dist["attempts"].as_u64().unwrap();
    assert_eq!(attempts, 32 + dist["duplicates"].as_u64().unwrap());
    let proposals = target["search"]["proposals"].as_u64().unwrap();
    assert!(proposals > 0 && proposals * 2 <= attempts + 1);
    assert_eq!(target["search"]["scored"], 32);
    assert_eq!(target["search"]["best"]["score"], "8589934590");
}

#[test]
fn confirmed_failures_count_once_and_replay_separately() {
    let report = check(
        "classify",
        &[
            "--classify",
            "small=x<7",
            "--target",
            "1+x",
            "--max-failures",
            "3",
            "--cover",
            "small:100",
        ],
        7,
    );
    let target = &report["targets"][0];
    assert_eq!(target["distribution"]["status"], "incomplete");
    assert_eq!(target["distribution"]["inputs"], 8);
    assert_eq!(target["distribution"]["labels"][0]["count"], 7);
    assert_eq!(target["search"]["scored"], 0);
    assert_eq!(target["failure"], target["failures"][0]);
    assert_eq!(target["failures"].as_array().unwrap().len(), 3);
    for (i, x) in ["0", "4", "7"].iter().enumerate() {
        let case = &target["failures"][i];
        assert_eq!(&case["input"]["x"], x);
        let token = case["replay"].as_str().unwrap();
        let repeated = check("classify", &["--replay", token], 7);
        let failure = &repeated["targets"][0]["failure"];
        assert_eq!(failure["kind"], case["kind"]);
        assert_eq!(failure["input"], case["input"]);
    }
}

#[test]
fn input_expressions_cannot_change_the_test() {
    for args in [
        &["--max-failures", "0"][..],
        &["--max-failures", "17"],
        &["--target", "x==1"],
        &["--target", "x;panic!()"],
        &["--target", "next(x)"],
        &["--target", "(x as u8)"],
        &["--target", "unknown+1"],
        &["--classify", "a=x"],
        &["--classify", "a=x>0", "--classify", "a=x>1"],
        &["--classify", "a=x>0", "--cover", "a:0/1"],
        &["--cover", "absent:1"],
        &["--max-failures", "2", "--coverage"],
        &["--target", "x", "--replay", "v1-01"],
        &["--target", "x", "--check-calls"],
    ] {
        let value = check("next", args, 2);
        assert!(
            value["targets"]
                .as_array()
                .is_none_or(|targets| targets.is_empty())
        );
    }
}

#[test]
fn a_precondition_panic_never_updates_the_score_or_a_label() {
    let source = "#[hax_lib::requires(10 / x > 1)] fn q(x:u8)->u8{x}";
    let report = Tester::default()
        .sample_with_objectives(
            source,
            "q",
            2,
            &Objectives {
                labels: vec![("all".into(), "true".into())],
                target: Some("-x".into()),
                ..Objectives::default()
            },
        )
        .unwrap();
    assert_eq!(report.exit_code(), 7, "{report:?}");
    let dist = report.distribution.as_ref().unwrap();
    assert_eq!(dist.attempts, 256);
    assert_eq!(dist.inputs, 5);
    assert_eq!(dist.filtered, 250);
    assert!(!dist.complete);
    assert_eq!(dist.labels[0].count, 5);
    let score = report.score.as_ref().unwrap();
    assert_eq!(score.scored, 5);
    assert_eq!(score.best.as_ref().unwrap().0, -1);
}
