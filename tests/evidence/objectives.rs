//! One evidence row per direct PBT method, even with several observations.
use super::{CLI, Value, convert, invalid, json, read, row, run};
use std::{fs, path::Path, process::Command};

const METHOD: &str = "/targets/0/methods/0";

fn sample(path: &Path, name: &str, flags: &[&str], code: i32) -> Value {
    let output = Command::new(CLI)
        .args(["test", "--json", "--pbt", "--function", name])
        .args(flags)
        .arg(path)
        .env("CI", "1")
        .env("VERIFICABLE_INCREMENTAL", "off")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{output:?}");
    let native: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(native["exit_code"], code);
    native
}

fn example(name: &str, flags: &[&str], code: i32) -> Value {
    sample(Path::new("tests/objectives/inputs.rs"), name, flags, code)
}

fn projected(native: &Value) -> Value {
    let doc = convert(native);
    assert_eq!(doc["report"]["exit_code"], native["exit_code"]);
    assert_eq!(doc["report"]["record_count"], 1);
    let method = row(&doc, METHOD);
    assert_eq!(
        method["status"],
        native["targets"][0]["methods"][0]["status"]
    );
    assert_eq!(method["target_status"], native["targets"][0]["status"]);
    assert!(method.get("private").is_none());
    for hidden in ["PRIVATE", "v1-", "classify", "first (line", "second (line"] {
        assert!(!doc.to_string().contains(hidden), "{doc}");
    }
    method.clone()
}

fn private(native: &Value) -> Value {
    let doc = read(run(&["--include-private"], native.to_string().as_bytes()));
    row(&doc, METHOD)["private"].clone()
}

fn reject_edits(native: &Value, edits: &[(&str, Value)]) {
    for (path, changed) in edits {
        let mut bad = native.clone();
        *bad.pointer_mut(path).unwrap() = changed.clone();
        eprintln!("Rejecting {path}");
        invalid(&bad);
    }
}

#[test]
fn two_panic_sites_and_one_postcondition_share_the_original_eight_inputs() {
    let native = example(
        "classify",
        &[
            "--max-failures",
            "3",
            "--classify",
            "PRIVATE=x<7",
            "--cover",
            "PRIVATE:100",
            "--target",
            "1+x",
        ],
        7,
    );
    let target = &native["targets"][0];
    let method = projected(&native);
    let counts = &method["counts"];
    assert_eq!(method["limits"]["max_failures"], 3);
    assert_eq!(counts["failures"], 3);
    assert_eq!(counts["function_panicked"], 2);
    assert_eq!(counts["ensures_violated"], 1);
    assert_eq!(counts["unstable"], 0);
    assert_eq!(counts["unconfirmed"], 0);
    assert_eq!(counts["inputs"], 8);
    assert_eq!(counts["label_0"], 7);
    assert_eq!(method["denominators"]["label_0"], 8);
    assert_eq!(method["limits"]["label_0_min_count"], 100);
    assert!(
        method["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("distribution_incomplete"))
    );
    assert!(counts.get("unmet_labels").is_none());
    assert_eq!(method["denominators"]["search_scored"], 0);
    assert_eq!(method["replay"]["mode"], "input_only");
    assert_eq!(method["replay"]["reproduced"], true);
    let payload = private(&native);
    assert_eq!(payload["replay"], target["failure"]["replay"]);
    for (i, failure) in target["failures"].as_array().unwrap().iter().enumerate() {
        let case = &payload["failures"][i];
        for key in ["input", "kind", "replay", "reproduced"] {
            assert_eq!(case[key], failure[key]);
        }
        assert_eq!(case["from_example"], false);
        assert!(case.get("message").is_none());
    }
    reject_edits(
        &native,
        &[
            ("/max_failures", json!(2)),
            ("/max_failures", json!(17)),
            ("/targets/0/failure", target["failures"][1].clone()),
            ("/targets/0/failures/1", target["failure"].clone()),
            ("/targets/0/failures/1/reproduced", json!(false)),
            ("/targets/0/failures/1/kind", json!("PRIVATE")),
            ("/targets/0/failures/1/method", json!("miri")),
            ("/targets/0/failures/1/replay", json!("")),
            ("/targets/0/unstable", Value::Null),
        ],
    );
    let mut truncated = native.clone();
    truncated["targets"][0]["failures"][1]["input_encoding"] = json!("json-prefix");
    invalid(&truncated);
    let mut orphan = native;
    orphan.as_object_mut().unwrap().remove("max_failures");
    invalid(&orphan);
}

#[test]
fn exact_and_unmet_fractions_use_admitted_inputs_and_anonymous_labels() {
    let flags = ["--classify", "PRIVATE=x%2==0", "--cover", "PRIVATE:1/3"];
    let passed = example("next", &flags, 6);
    let mut stricter = flags;
    stricter[3] = "PRIVATE:1/2";
    let unmet = example("next", &stricter, 8);
    for (native, tag, misses, divisor) in [
        (&passed, "distribution_passed", 0, 3),
        (&unmet, "distribution_unmet", 1, 2),
    ] {
        let method = projected(native);
        assert!(method["reasons"].as_array().unwrap().contains(&json!(tag)));
        assert_eq!(method["counts"]["label_0"], 127);
        assert_eq!(method["denominators"]["label_0"], 255);
        assert_eq!(method["denominators"]["inputs"], 256);
        assert_eq!(method["counts"]["unmet_labels"], misses);
        assert_eq!(method["denominators"]["unmet_labels"], 1);
        assert_eq!(method["limits"]["label_0_min_numerator"], 1);
        assert_eq!(method["limits"]["label_0_min_denominator"], divisor);
        assert!(method.get("replay").is_none());
    }
    reject_edits(
        &unmet,
        &[
            ("/targets/0/distribution/inputs", json!(256)),
            ("/targets/0/distribution/status", json!("passed")),
            ("/targets/0/distribution/labels/0/status", json!("passed")),
            (
                "/targets/0/distribution/labels/0/fraction",
                json!([127, 256]),
            ),
            (
                "/targets/0/distribution/labels/0/min_fraction",
                json!([1, 3]),
            ),
            ("/targets/0/distribution/labels/0/count", json!(256)),
        ],
    );
}

#[test]
fn target_scores_are_private_and_undefined_measurements_are_not_misses() {
    let native = example(
        "load",
        &["--seed", "42", "--cases", "32", "--target", "x+y"],
        6,
    );
    let method = projected(&native);
    let search = &native["targets"][0]["search"];
    assert_eq!(method["counts"]["search_proposals"], search["proposals"]);
    assert_eq!(
        method["denominators"]["search_proposals"],
        method["counts"]["attempts"]
    );
    assert_eq!(method["counts"]["search_scored"], 32);
    assert_eq!(method["denominators"]["search_scored"], 32);
    assert!(!method.to_string().contains("x+y"));
    assert!(!method.to_string().contains("8589934590"));
    assert!(method.get("replay").is_none());
    assert_eq!(private(&native)["search_best"], search["best"]);
    reject_edits(
        &native,
        &[
            ("/targets/0/search/best", Value::Null),
            ("/targets/0/search/scored", json!(u64::MAX)),
            ("/targets/0/search/undefined", json!(1)),
            ("/targets/0/search/proposals", json!(u64::MAX)),
        ],
    );
    let mut other = native.clone();
    other["targets"][0]["search"]["expression"] = json!("y+x");
    assert_ne!(
        convert(&native)["report"]["settings_sha256"],
        convert(&other)["report"]["settings_sha256"]
    );
    other["targets"][0]["search"]["best"]["replay_available"] = json!(false);
    invalid(&other);

    let undefined = example(
        "load",
        &[
            "--cases",
            "32",
            "--target",
            "1/(x-x)",
            "--classify",
            "PRIVATE=1/(x-x)>0",
        ],
        8,
    );
    let method = projected(&undefined);
    assert_eq!(method["counts"]["distribution_undefined"], 32);
    assert_eq!(method["counts"]["search_undefined"], 32);
    assert_eq!(method["counts"]["search_scored"], 0);
    assert_eq!(method["denominators"]["search_scored"], 32);
    assert!(method["counts"].get("unmet_labels").is_none());
    assert!(method.get("replay").is_none());
    assert!(private(&undefined).is_null());
}

#[test]
fn only_confirmed_observations_can_supply_the_primary_replay() {
    // The four outcomes from corpus_choice, including a changing panic
    // message and an unwind with no location.
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("PRIVATE.rs");
    fs::write(
        &path,
        r#"
#[hax_lib::ensures(|r| r == x)]
fn probe(x: u8) -> u8 {
    if x == 0 { panic!("PRIVATE {}", std::process::id()) }
    if x == 1 { panic!("PRIVATE") }
    if x == 2 { std::panic::resume_unwind(Box::new(x)) }
    if x == 3 { return 0 }
    x
}"#,
    )
    .unwrap();
    let mut native = sample(&path, "probe", &["--max-failures", "3"], 7);
    let method = projected(&native);
    let payload = private(&native);
    assert_eq!(method["counts"]["failures"], 2);
    assert_eq!(method["counts"]["function_panicked"], 1);
    assert_eq!(method["replay"]["reproduced"], true);
    assert!(
        method["uncovered"]
            .as_array()
            .unwrap()
            .contains(&json!("failure_reproduction"))
    );
    for group in ["unstable", "unconfirmed"] {
        assert_eq!(method["counts"][group], 1);
        assert_eq!(payload[group][0]["reproduced"], false);
        assert_eq!(
            payload[group][0]["replay"],
            native["targets"][0][group][0]["replay"]
        );
    }
    assert!(!payload.to_string().contains("PRIVATE"));
    reject_edits(
        &native,
        &[
            ("/targets/0/unconfirmed/0/reproduced", json!(true)),
            ("/targets/0/unstable/0/shrunk", json!(true)),
            (
                "/targets/0/failures/1/replay",
                native["targets"][0]["unstable"][0]["replay"].clone(),
            ),
        ],
    );

    // The deadline can expire after a confirmation.
    native["exit_code"] = json!(124);
    native["status"] = json!("timeout");
    native["error"] = json!({"kind":"timeout"});
    native["targets"][0]["status"] = json!("timeout");
    native["targets"][0]["missing"] = json!(["pbt"]);
    native["targets"][0]["methods"][0]["status"] = json!("timeout");
    let doc = convert(&native);
    assert_eq!(doc["report"]["exit_code"], 124);
    assert_eq!(row(&doc, METHOD)["counts"]["failures"], 2);

    native["exit_code"] = json!(8);
    native["error"] = Value::Null;
    native["status"] = json!("incomplete");
    let target = &mut native["targets"][0];
    target["status"] = json!("incomplete");
    target["methods"][0]["status"] = json!("missing");
    target["failure"] = Value::Null;
    target["failures"] = json!([]);
    let method = projected(&native);
    assert_eq!(method["counts"]["failures"], 0);
    assert!(method.get("replay").is_none());
    assert!(private(&native).get("replay").is_none());
}

#[test]
#[cfg(any(unix, windows))]
fn history_contributes_observations_outside_the_fresh_budget() {
    let home = verificable::Workspace::create(None).unwrap();
    let project = home.dir().join("project");
    fs::create_dir(&project).unwrap();
    let path = project.join("PRIVATE.rs");
    let history = home.dir().join("history");
    fs::write(
        &path,
        "#[hax_lib::requires(1 / (x ^ 13) <= 1)] pub fn probe(x: i32) {}",
    )
    .unwrap();
    let measure = |cases, code| {
        sample(
            &path,
            "probe",
            &[
                "--max-failures",
                "3",
                "--classify",
                "PRIVATE=x>=0",
                "--examples",
                history.to_str().unwrap(),
                "--cases",
                cases,
            ],
            code,
        )
    };
    let cold = projected(&measure("256", 7));
    assert_eq!(cold["counts"]["examples_saved"], 1);
    assert_eq!(cold["counts"]["examples_replayed"], 0);
    assert_eq!(cold["counts"]["example_failures"], 0);
    let mut warm = measure("1", 7);
    let method = projected(&warm);
    let counts = &method["counts"];
    assert_eq!(counts["examples_replayed"], 1);
    assert_eq!(counts["example_failures"], 1);
    assert_eq!(counts["attempts"], counts["inputs"]);
    assert_eq!(method["denominators"]["label_0"], counts["inputs"]);
    assert!(
        method["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("failure_from_example"))
    );
    assert_eq!(private(&warm)["failures"][0]["from_example"], true);
    reject_edits(
        &warm,
        &[
            ("/failure_from_example", json!(false)),
            ("/targets/0/example_replays", json!([])),
            ("/targets/0/example_replays", json!(["v1-00"])),
            ("/examples/replayed", json!(0)),
            ("/examples/unreproduced", json!(1)),
        ],
    );

    // Reconstruct two fresh panics followed by the stored guard panic. A
    // second tape was unstable both during discovery and on a stored retry.
    warm.as_object_mut().unwrap().remove("failure_from_example");
    let fresh = json!({"kind":"function_panicked", "method":"pbt", "message":"PRIVATE",
        "replay":"v1-00", "input":{"x":"0"}, "result":null, "order":[],
        "reproduced":true, "shrunk":true});
    let mut second = fresh.clone();
    second["replay"] = json!("v1-01");
    second["input"]["x"] = json!("-1");
    second["message"] = json!("PRIVATE second");
    let target = &mut warm["targets"][0];
    target["failures"] = json!([fresh, second, target["failure"]]);
    target["failure"] = fresh;
    let mut unstable = target["failure"].clone();
    unstable["replay"] = json!("v1-02");
    unstable["input"]["x"] = json!("1");
    unstable["reproduced"] = json!(false);
    unstable["shrunk"] = json!(false);
    target["example_replays"] = json!([target["failures"][2]["replay"], unstable["replay"]]);
    target["unstable"] = json!([unstable, unstable]);
    warm["examples"]["replayed"] = json!(2);
    warm["examples"]["same_failure"] = json!(2);
    warm["examples"]["unreproduced"] = json!(1);
    let mixed = projected(&warm);
    assert_eq!(mixed["counts"]["failures"], 3);
    assert_eq!(mixed["counts"]["function_panicked"], 2);
    assert_eq!(mixed["counts"]["example_failures"], 1);
    assert_eq!(mixed["counts"]["unstable"], 2);
    assert_eq!(mixed["counts"]["example_unstable"], 1);
    assert_eq!(mixed["counts"]["inputs"], counts["inputs"]);
    assert!(
        !mixed["reasons"]
            .as_array()
            .unwrap()
            .contains(&json!("failure_from_example"))
    );
    let payload = private(&warm);
    assert_eq!(payload["replay"], "v1-00");
    assert_eq!(payload["failures"][0]["from_example"], false);
    assert_eq!(payload["failures"][1]["from_example"], false);
    assert_eq!(payload["failures"][2]["from_example"], true);
    assert_eq!(payload["unstable"][0]["from_example"], false);
    assert_eq!(payload["unstable"][1]["from_example"], true);
    reject_edits(
        &warm,
        &[
            ("/targets/0/unstable/0/input/x", json!("2")),
            ("/targets/0/example_replays/1", json!("v1-1a")),
        ],
    );
    warm["failure_from_example"] = json!(true);
    invalid(&warm);

    fs::write(&path, "pub fn probe(x: i32) {}").unwrap();
    let fixed = projected(&measure("1", 6));
    assert_eq!(fixed["counts"]["examples_passed"], 1);
    assert_eq!(fixed["counts"]["failures"], 0);
    assert!(fixed.get("replay").is_none());
}
