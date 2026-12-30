use super::{Evidence, Observer};
use serde_json::{Value, json};
use std::{path::Path, time::Duration};
use verificable::testing::{Failure, Kind, Method, MethodStatus, Status, Tester};

fn evaluate(observer: Observer, code: i32, value: &Value, name: &str) -> Evidence {
    observer.evaluate(
        Some(code),
        &serde_json::to_vec(value).unwrap(),
        Some(name),
        "2024",
    )
}

#[test]
fn commands_select_one_function_and_treat_paths_as_literals() {
    let cli = Path::new("cargo-verificable");
    let command = |observer: Observer| {
        observer
            .command(
                cli,
                Path::new("-old file.rs"),
                Path::new("--json"),
                Some("OrderLine::refund"),
                Duration::from_millis(1200),
                "2024",
            )
            .unwrap()
    };
    let pbt = command(Observer::Pbt);
    assert_eq!(pbt.get_program(), cli);
    assert!(pbt.get_args().eq([
        "test",
        "--json",
        "--pbt",
        "--edition",
        "2024",
        "--timeout",
        "2",
        "--function",
        "OrderLine::refund",
        "--",
        "--json"
    ]));
    let lean = command(Observer::Lean);
    assert_eq!(lean.get_program(), cli);
    let old = Path::new(".").join("-old file.rs");
    assert!(lean.get_args().eq([
        "compare",
        "--json",
        "--baseline",
        old.to_str().unwrap(),
        "--recheck",
        "--edition",
        "2024",
        "--function",
        "OrderLine::refund",
        "--",
        "--json"
    ]));
}

#[test]
fn an_unknown_or_unsafe_selection_never_falls_back_to_a_file() {
    let path = Path::new("source.rs");
    for observer in [Observer::Pbt, Observer::Lean] {
        for name in [
            None,
            Some(""),
            Some("--json"),
            Some("2bad"),
            Some("a::"),
            Some("a::b::c"),
            Some("a\nb"),
            Some("a\0b"),
            Some("a;exit"),
        ] {
            assert!(
                observer
                    .command(path, path, path, name, Duration::from_secs(1), "2024")
                    .is_err()
            );
            assert_eq!(
                observer.evaluate(Some(0), b"{}", name, "2024").status,
                "unsupported"
            );
        }
        assert!(
            observer
                .command(path, path, path, Some("value"), Duration::ZERO, "2024")
                .is_err()
        );
    }
}

#[test]
fn pbt_uses_the_requested_edition_and_rejects_results_from_another() {
    let path = Path::new("source.rs");
    let function = Some("value");
    for (edition, other, code, expected) in [
        ("2018", "2024", 7, "caught"),
        ("2021", "2024", 7, "caught"),
        ("2024", "2021", 6, "passed"),
    ] {
        let command = Observer::Pbt
            .command(path, path, path, function, Duration::from_secs(1), edition)
            .unwrap();
        let mut args = command.get_args();
        assert!(args.any(|arg| arg == "--edition"));
        assert_eq!(args.next(), Some(edition.as_ref()));
        let mut report = pbt((code == 7).then_some(Kind::FunctionPanicked));
        report["edition"] = json!(edition);
        let stdout = serde_json::to_vec(&report).unwrap();
        let result = Observer::Pbt.evaluate(Some(code), &stdout, function, edition);
        assert_eq!(result.status, expected);
        assert_eq!(serde_json::to_value(result).unwrap()["edition"], edition);
        let wrong = Observer::Pbt.evaluate(Some(code), &stdout, function, other);
        assert_eq!(wrong.status, "error");
        assert!(wrong.edition.is_none());
    }
}

#[test]
fn lean_rechecks_only_accept_the_requested_edition() {
    let path = Path::new("source.rs");
    let function = Some("value");
    for (edition, other) in [("2021", "2024"), ("2024", "2021")] {
        let cmd = Observer::Lean
            .command(path, path, path, function, Duration::from_secs(1), edition)
            .unwrap();
        let mut args = cmd.get_args();
        assert!(args.any(|arg| arg == "--edition"));
        assert_eq!(args.next(), Some(edition.as_ref()));
        let mut report = comparison(0, "unchanged", "verified");
        report["recheck"]["edition"] = json!(edition);
        let stdout = serde_json::to_vec(&report).unwrap();
        let proof = Observer::Lean.evaluate(Some(0), &stdout, function, edition);
        assert_eq!(proof.status, "passed");
        assert_eq!(proof.edition, Some(edition));
        let wrong = Observer::Lean.evaluate(Some(0), &stdout, function, other);
        assert_eq!(wrong.status, "error");
        assert!(wrong.edition.is_none() && wrong.replayed.is_none());
        report["recheck"].as_object_mut().unwrap().remove("edition");
        let missing = Observer::Lean.evaluate(
            Some(0),
            &serde_json::to_vec(&report).unwrap(),
            function,
            edition,
        );
        assert_eq!(missing.status, "error");
        assert!(missing.edition.is_none() && missing.replayed.is_none());
    }
}

#[test]
fn unsupported_editions_cannot_start_an_observer_or_reuse_a_proof() {
    let path = Path::new("source.rs");
    let proof = serde_json::to_vec(&comparison(0, "unchanged", "verified")).unwrap();
    for (observer, edition) in [
        (Observer::Lean, "2018"),
        (Observer::Pbt, "2015"),
        (Observer::Pbt, "--prove"),
        (Observer::Pbt, ""),
    ] {
        let function = Some("value");
        assert!(
            observer
                .command(path, path, path, function, Duration::from_secs(1), edition)
                .is_err()
        );
        let result = observer.evaluate(Some(0), &proof, function, edition);
        assert_eq!(result.status, "unsupported");
        assert!(result.replayed.is_none());
    }
}

fn pbt(failure: Option<Kind>) -> Value {
    let source = "#[hax_lib::ensures(|r| r == x)] pub fn value(x: usize) -> usize { x }";
    let mut report = Tester::default().plan(source, Some("value")).unwrap();
    let target = &mut report.targets[0];
    let run = &mut target.methods[0];
    run.inputs = 1000;
    run.attempts = 1000;
    if let Some(kind) = failure {
        target.status = Status::Failed;
        run.status = MethodStatus::Failed;
        target.failure = Some(Failure {
            kind,
            method: Method::Pbt,
            input: vec![("x".into(), "PRIVATE INPUT".into())],
            message: "/tmp/PRIVATE.rs".into(),
            result: Some("PRIVATE RESULT".into()),
            order: vec![],
            replay: "v1-0a".into(),
            reproduced: true,
            shrunk: true,
        });
    } else {
        target.status = Status::Tested;
        run.status = MethodStatus::Passed;
    }
    report.json()
}

fn reject_changes(observer: Observer, code: i32, original: &Value, changes: &[(&str, Value)]) {
    for (field, replacement) in changes {
        let mut report = original.clone();
        *report.pointer_mut(field).unwrap() = replacement.clone();
        let result = evaluate(observer, code, &report, "value");
        assert_eq!(result.status, "error", "{field}");
    }
}

#[test]
fn passing_pbt_requires_the_selected_function_and_all_required_methods() {
    let report = pbt(None);
    let result = evaluate(Observer::Pbt, 6, &report, "value");
    assert_eq!(result.status, "passed");
    assert_eq!((result.inputs, result.seed), (Some(1000), Some(0)));
    assert_eq!(result.property, Some("contracts"));
    let target = &report["targets"][0];
    reject_changes(
        Observer::Pbt,
        6,
        &report,
        &[
            ("/scope", json!("file")),
            ("/edition", Value::Null),
            ("/targets", json!([])),
            ("/targets", json!([target, target])),
            ("/targets/0/name", json!("other")),
            ("/targets/0/status", json!("verified")),
            ("/targets/0/classes", json!(["unsafe"])),
            ("/targets/0/methods", json!([])),
            ("/targets/0/methods/0/name", json!("miri")),
            ("/targets/0/methods/0/inputs", json!(0)),
            ("/targets/0/methods/0/inputs", json!(999)),
            ("/targets/0/methods/0/attempts", json!(999)),
            ("/targets/0/methods/0/status", json!("missing")),
            ("/targets/0/missing", json!(["pbt"])),
            ("/verified", json!(true)),
            ("/error", json!({"kind":"tool"})),
            ("/status", json!("failed")),
            ("/exit_code", json!(7)),
        ],
    );
}

#[test]
fn exhaustive_domains_can_be_smaller_than_the_default_case_budget() {
    let mut report = pbt(None);
    let run = &mut report["targets"][0]["methods"][0];
    run["inputs"] = json!(256);
    run["attempts"] = json!(256);
    run["exhaustive"] = json!(true);
    let result = evaluate(Observer::Pbt, 6, &report, "value");
    assert_eq!((result.status, result.inputs), ("passed", Some(256)));
}

#[test]
fn only_reproduced_pbt_counterexamples_count_and_private_values_stay_local() {
    let report = pbt(Some(Kind::EnsuresViolated));
    let result = evaluate(Observer::Pbt, 7, &report, "value");
    assert_eq!(result.status, "caught");
    assert_eq!(result.failure_kind, Some("ensures_violated"));
    assert_eq!(result.reproduced, Some(true));
    let output = serde_json::to_string(&result).unwrap();
    assert!(!output.contains("PRIVATE") && !output.contains("v1-"));
    reject_changes(
        Observer::Pbt,
        7,
        &report,
        &[
            ("/targets/0/failure", Value::Null),
            ("/targets/0/failure/kind", json!("PRIVATE")),
            ("/targets/0/failure/input", Value::Null),
            ("/targets/0/failure/method", json!("miri")),
            ("/targets/0/failure/replay", json!("v1-\nPRIVATE")),
            ("/targets/0/failure/replay", json!("v1-0")),
            ("/targets/0/methods/0/status", json!("passed")),
            ("/targets/0/property", json!("panic_freedom")),
        ],
    );
    let mut unconfirmed = pbt(Some(Kind::FunctionPanicked));
    unconfirmed["targets"][0]["failure"]["reproduced"] = json!(false);
    let result = evaluate(Observer::Pbt, 7, &unconfirmed, "value");
    assert_eq!(result.status, "incomplete");
    assert_eq!(result.reproduced, Some(false));
    for (kind, status) in [
        (Kind::FunctionPanicked, "caught"),
        (Kind::TimedOut, "timeout"),
        (Kind::RequiresPanicked, "incomplete"),
        (Kind::EnsuresPanicked, "incomplete"),
    ] {
        assert_eq!(
            evaluate(Observer::Pbt, 7, &pbt(Some(kind)), "value").status,
            status
        );
    }
}

#[test]
fn proof_required_is_explicit_and_diagnostics_do_not_echo_tool_output() {
    let plan = Tester::default()
        .plan("fn value(x: u8) -> u8 { x }", Some("value"))
        .unwrap();
    let result = evaluate(Observer::Pbt, 8, &plan.json(), "value");
    assert_eq!(result.status, "incomplete");
    assert!(result.reason.contains("proof_required"));
    let mut report = Tester::default()
        .plan("fn value(x: usize) -> usize { x }", Some("value"))
        .unwrap()
        .json();
    assert_eq!(
        evaluate(Observer::Pbt, 8, &report, "value").status,
        "incomplete"
    );
    for (code, status, kind, stage, expected, reason) in [
        (3, "tool_error", "tool", "test-build", "error", "build"),
        (3, "tool_error", "launch", "PRIVATE", "error", "tool"),
        (124, "timeout", "timeout", "test", "timeout", "timed out"),
    ] {
        report["exit_code"] = json!(code);
        report["status"] = json!(status);
        report["error"] = json!({"kind":kind, "stage":stage, "message":"PRIVATE"});
        let result = evaluate(Observer::Pbt, code, &report, "value");
        assert_eq!(result.status, expected);
        assert!(result.reason.contains(reason));
        assert!(!result.reason.contains("PRIVATE"));
    }
}

fn comparison(code: i32, status: &str, recheck: &str) -> Value {
    let theorems = if recheck == "verified" {
        vec![json!({
            "target": "value", "name":"subject.value.spec.proof", "mode":"contracts",
            "goals":0, "closed_by":"hax_mvcgen", "axioms":["propext","Quot.sound"],
            "correspondence": {
                "body":"Verificable.Source.value.body_eq",
                "post":"Verificable.Source.value.post_eq",
                "spec":"subject.value.spec.correspondence",
                "layout":null, "pre":null,
            }
        })]
    } else {
        Vec::new()
    };
    json!({
        "version":env!("CARGO_PKG_VERSION"), "function":"value",
        "baseline_scope":"function", "current_scope":"function",
        "exit_code":code, "status":status, "review_required":matches!(code, 2 | 5),
        "message":(code != 0).then_some("PRIVATE"), "changes":[],
        "recheck":{"edition":"2024","status":recheck,"replayed":theorems.len(),"theorems":theorems},
    })
}

#[test]
fn lean_needs_a_replayed_theorem_and_matching_source_correspondence() {
    let report = comparison(0, "unchanged", "verified");
    let result = evaluate(Observer::Lean, 0, &report, "value");
    assert_eq!(result.status, "passed");
    assert_eq!(result.replayed, Some(1));
    reject_changes(
        Observer::Lean,
        0,
        &report,
        &[
            ("/function", json!("other")),
            ("/baseline_scope", json!("partial")),
            ("/current_scope", json!("file")),
            ("/review_required", json!(true)),
            ("/changes", json!([{"before":"PRIVATE"}])),
            ("/recheck/status", json!("not_requested")),
            ("/recheck/replayed", json!(0)),
            ("/recheck/theorems", json!([])),
            ("/recheck/theorems/0/target", json!("other")),
            (
                "/recheck/theorems/0/name",
                json!("subject.other.spec.proof"),
            ),
            ("/recheck/theorems/0/axioms", json!(["sorryAx"])),
            ("/recheck/theorems/0/goals", json!(1)),
            ("/recheck/theorems/0/correspondence", Value::Null),
            (
                "/recheck/theorems/0/correspondence/body",
                json!("Verificable.Source.other.body_eq"),
            ),
        ],
    );
}

#[test]
fn method_replay_includes_the_owner_and_layout() {
    let name = "A::value";
    let mut report = comparison(0, "unchanged", "verified");
    report["function"] = json!(name);
    let theorem = &mut report["recheck"]["theorems"][0];
    theorem["target"] = json!(name);
    theorem["name"] = json!("subject.verificable_method_41_value.spec.proof");
    theorem["correspondence"] = json!({
        "body":"Verificable.Source.verificable_method_41_value.body_eq",
        "post":"Verificable.Source.verificable_method_41_value.post_eq",
        "pre":"Verificable.Source.verificable_method_41_value.pre_eq",
        "spec":"subject.verificable_method_41_value.spec.correspondence",
        "layout":"Verificable.Source.layout_verificable_method_41_value",
    });
    assert_eq!(evaluate(Observer::Lean, 0, &report, name).status, "passed");
    report["function"] = json!("B::value");
    report["recheck"]["theorems"][0]["target"] = json!("B::value");
    assert_eq!(
        evaluate(Observer::Lean, 0, &report, "B::value").status,
        "error"
    );
}

#[test]
fn an_open_goal_is_only_unproven_and_review_is_never_a_pass() {
    for (code, status, recheck, expected) in [
        (1, "open_goals", "open_goals", "unproven"),
        (2, "input_error", "unavailable", "unsupported"),
        (3, "tool_error", "tool_error", "error"),
        (5, "review_required", "unavailable", "incomplete"),
        (5, "review_required", "verified", "incomplete"),
        (124, "timeout", "timeout", "timeout"),
        (0, "unchanged", "not_requested", "error"),
        (1, "open_goals", "verified", "error"),
    ] {
        let report = comparison(code, status, recheck);
        let result = evaluate(Observer::Lean, code, &report, "value");
        assert_eq!(result.status, expected);
        assert!(!serde_json::to_string(&result).unwrap().contains("PRIVATE"));
    }
    let mut changed = comparison(1, "open_goals", "open_goals");
    changed["review_required"] = json!(true);
    changed["changes"] = json!([{"kind":"ensures","before":"PRIVATE SOURCE"}]);
    let result = evaluate(Observer::Lean, 1, &changed, "value");
    assert_eq!(result.status, "unproven");
    assert_eq!(result.review_required, Some(true));
    assert!(!serde_json::to_string(&result).unwrap().contains("PRIVATE"));
}

#[test]
fn malformed_truncated_duplicate_or_inconsistent_reports_are_errors() {
    for (observer, code, report) in [
        (Observer::Lean, 0, comparison(0, "unchanged", "verified")),
        (Observer::Pbt, 6, pbt(None)),
        (Observer::Pbt, 7, pbt(Some(Kind::FunctionPanicked))),
    ] {
        let json = report.to_string();
        let mut invalid = b"{\"extra\":\"".to_vec();
        invalid.extend_from_slice(b"\xff\",");
        invalid.extend_from_slice(&json.as_bytes()[1..]);
        assert_eq!(
            observer
                .evaluate(Some(code), &invalid, Some("value"), "2024")
                .status,
            "error"
        );
        let duplicate = format!("{{\"exit_code\":{code},{}", &json[1..]);
        for text in [
            "",
            "{}",
            &json[..json.len() - 1],
            &format!("{json} {json}"),
            &duplicate,
        ] {
            assert_eq!(
                observer
                    .evaluate(Some(code), text.as_bytes(), Some("value"), "2024")
                    .status,
                "error"
            );
        }
        for exit in [None, Some(101), Some(code + 256)] {
            assert_eq!(
                observer
                    .evaluate(exit, json.as_bytes(), Some("value"), "2024")
                    .status,
                "error"
            );
        }
        assert_eq!(evaluate(observer, code, &report, "other").status, "error");
    }
}
