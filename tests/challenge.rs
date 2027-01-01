//! These checks use the public command with no compiler or proof tools on PATH.
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs, path::Path, process::Command};

#[path = "../demo/challenge/minimum.rs"]
mod minimum;
#[path = "../demo/challenge/weak.rs"]
#[allow(unused_variables)]
mod weak;

const WEAK: &str = include_str!("../demo/challenge/weak.rs");
const MINIMUM: &str = include_str!("../demo/challenge/minimum.rs");
const REFUND: &str = include_str!("../demo/challenge/refund.json");
const BOUNDARY: &str = include_str!("../demo/challenge/boundary.rs");
const CREDIT: &str = include_str!("../demo/challenge/boundary.json");
const IMPOSSIBLE: &str = include_str!("../demo/challenge/impossible.rs");
const ID: &str = "#[hax_lib::ensures(|r| r == x)]\nfn ident(x: u8) -> u8 { x }";
const ONE: &str = r#"{
    "parameters":["x"],"allowed":[{"inputs":[0],"expected":0,"forbidden":[1]}],"rejected":[]
}"#;

fn cli(root: &Path) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.args(["verificable", "challenge"])
        .current_dir(root)
        .env("PATH", root)
        .env("CARGO_HOME", root)
        .env_remove("CARGO");
    cmd
}

fn challenge(source: &str, examples: Option<&str>, args: &[&str], code: i32) -> Value {
    let directory = tempfile::tempdir().unwrap();
    let root = directory.path();
    let mut cmd = cli(root);
    fs::write(root.join("-input.rs"), source).unwrap();
    if let Some(examples) = examples {
        fs::write(root.join("reviewed cases.json"), examples).unwrap();
        cmd.args(["--examples", "reviewed cases.json"]);
    }
    let run = cmd
        .arg("--json")
        .args(args)
        .args(["--", "-input.rs"])
        .output()
        .unwrap();
    assert_eq!(fs::read(root.join("-input.rs")).unwrap(), source.as_bytes());
    if let Some(examples) = examples {
        assert_eq!(
            fs::read(root.join("reviewed cases.json")).unwrap(),
            examples.as_bytes()
        );
    }
    assert_eq!(
        fs::read_dir(root).unwrap().count(),
        1 + usize::from(examples.is_some())
    );
    assert_eq!(run.status.code(), Some(code), "{run:?}");
    let text = String::from_utf8(run.stdout).unwrap();
    assert_eq!(text.lines().count(), 1);
    let report: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(report["exit_code"], code);
    assert_eq!(report["verified"], false);
    assert!(
        report
            .get("implementation_mutation_score")
            .is_some_and(Value::is_null)
    );
    let edits = rows(&report["mutations"]);
    let summary = &report["summary"];
    assert_eq!(summary["attempted"], edits.len());
    assert_eq!(
        summary["planned"],
        edits.len() + summary["not_run"].as_u64().unwrap() as usize
    );
    for status in [
        "detected",
        "survived",
        "equivalent",
        "missing_oracle",
        "invalid_edit",
        "bounded",
        "unsupported",
        "timeout",
    ] {
        assert_eq!(
            summary[status],
            edits.iter().filter(|e| e["status"] == status).count()
        );
    }
    for edit in edits {
        let start = edit["start"].as_u64().unwrap() as usize;
        let end = edit["end"].as_u64().unwrap() as usize;
        let mut copy = source.to_owned();
        assert_eq!(copy[start..end], *edit["before"].as_str().unwrap());
        copy.replace_range(start..end, edit["after"].as_str().unwrap());
        let hash = edit["source_sha256"].as_str().unwrap();
        for (i, byte) in Sha256::digest(copy.as_bytes()).iter().enumerate() {
            assert_eq!(
                u8::from_str_radix(&hash[2 * i..2 * i + 2], 16).unwrap(),
                *byte
            );
        }
        assert_ne!(report["source_sha256"], hash);
        if edit["status"] == "detected" {
            assert_eq!(edit["analysis"]["status"], "different");
            assert!(!rows(&edit["differences"]).is_empty());
        }
    }
    report
}

fn rows(value: &Value) -> &[Value] {
    value.as_array().unwrap()
}

fn has(rows: &[Value], key: &str, value: &str) -> bool {
    rows.iter().any(|row| row[key] == value)
}

#[test]
fn a_replayed_cap_still_accepts_the_wrong_refunds() {
    for (function, actual) in [
        ("refund_zero", weak::refund_zero(10000, 100)),
        ("refund_full", weak::refund_full(10000, 100)),
    ] {
        let report = challenge(WEAK, Some(REFUND), &["--function", function], 5);
        assert_eq!(report["status"], "review_required");
        let first = &report["original"]["examples"][0];
        assert_eq!(first["inputs"], json!([10000, 100]));
        assert_eq!(first["expected"], 100);
        assert_eq!(first["actual"], actual);
        assert_eq!(first["actual_accepted"], true);
        assert!(rows(&first["findings"]).contains(&json!("wrong_result")));
        assert!(rows(&first["findings"]).contains(&json!("forbidden_result_accepted")));
        assert_eq!(report["summary"]["survived"], 0);
    }
}

#[test]
fn the_minimum_meets_the_reviewed_examples_and_they_distinguish_each_edit() {
    let report = challenge(MINIMUM, Some(REFUND), &[], 0);
    assert_eq!(report["status"], "challenged");
    assert_eq!(report["original"]["examples"][0]["actual"], 100);
    assert_eq!(report["original"]["examples"][5]["actual"], u64::MAX);
    for example in rows(&report["original"]["examples"]) {
        let inputs = &example["inputs"];
        let paid = inputs[0].as_u64().unwrap();
        let requested = inputs[1].as_u64().unwrap();
        assert_eq!(example["actual"], minimum::refund_min(paid, requested));
        assert_eq!(example["expected"], paid.min(requested));
    }
    assert_eq!(report["summary"]["findings"], 0);
    let edits = rows(&report["mutations"]);
    for kind in ["replace_with_true", "relax_comparison", "narrow_domain"] {
        assert!(has(edits, "kind", kind), "{edits:?}");
    }
    assert_eq!(report["summary"]["detected"], edits.len());
    for edit in edits {
        assert_eq!(edit["status"], "detected");
        assert!(!rows(&edit["differences"]).is_empty());
        assert_eq!(rows(&edit["domains"]).len(), 6);
    }
}

#[test]
fn reviewed_wrong_answers_determine_the_exact_minimum_differences() {
    let report = challenge(MINIMUM, Some(REFUND), &[], 0);
    let oracle: Value = serde_json::from_str(REFUND).unwrap();
    for edit in rows(&report["mutations"])
        .iter()
        .filter(|edit| edit["contract"] == "ensures")
    {
        let mut changes = Vec::new();
        for case in rows(&oracle["allowed"]) {
            let inputs = &case["inputs"];
            let paid = inputs[0].as_u64().unwrap();
            let requested = inputs[1].as_u64().unwrap();
            let minimum = paid.min(requested);
            for wrong in rows(&case["forbidden"]) {
                let result = wrong.as_u64().unwrap();
                assert_ne!(result, minimum);
                let accepted = match edit["after"].as_str().unwrap() {
                    "<=" => result <= minimum,
                    ">=" => result >= minimum,
                    "true" => true,
                    other => panic!("unexpected edit {other}"),
                };
                if accepted {
                    changes.push(json!({
                        "reason": "admitted_forbidden_result", "inputs": inputs,
                        "result": result, "expected": minimum, "before": false, "after": true
                    }));
                }
            }
        }
        assert_eq!(rows(&edit["differences"]), changes);
        assert_eq!(edit["comparisons"], 14);
    }
}

#[test]
fn loss_of_a_boundary_is_separate_from_a_vacuous_implication() {
    let report = challenge(BOUNDARY, Some(CREDIT), &[], 5);
    let checks = rows(&report["original"]["checks"]);
    assert!(has(checks, "status", "unreachable_guard"));
    assert!(has(checks, "status", "tautology"));
    let edits = rows(&report["mutations"]);
    assert!(
        edits
            .iter()
            .any(|e| e["kind"] == "drop_clause" && e["status"] == "equivalent")
    );
    let loss = edits
        .iter()
        .find(|e| {
            rows(&e["differences"])
                .iter()
                .any(|d| d["reason"] == "lost_allowed_input" && d["inputs"] == json!([100]))
        })
        .unwrap();
    assert_eq!(loss["status"], "detected");
    assert_eq!(loss["domains"][1]["before"], true);
    assert_eq!(loss["domains"][1]["after"], false);
    assert_eq!(loss["domains"][3]["before"], false);
    assert_eq!(loss["domains"][3]["after"], false);
    assert!(edits.iter().any(|e| {
        rows(&e["differences"])
            .iter()
            .any(|d| d["reason"] == "admitted_rejected_input" && d["inputs"] == json!([0]))
    }));
}

#[test]
fn impossible_arithmetic_is_distinct_from_a_bounded_search_and_overflow() {
    for (source, status) in [
        (IMPOSSIBLE.to_owned(), "impossible"),
        (IMPOSSIBLE.replace("u8", "u32"), "unknown"),
        (IMPOSSIBLE.replace("x <= 127 && ", ""), "panics"),
    ] {
        let report = challenge(&source, None, &[], 8);
        assert_eq!(report["original"]["precondition"]["status"], status);
        assert_eq!(report["mutations"], json!([]));
        assert!(!report["reason"].as_str().unwrap().is_empty());
    }
}

#[test]
fn a_survivor_has_a_difference_and_an_oracle_which_did_not_see_it() {
    let no_examples = challenge(ID, None, &[], 8);
    assert_eq!(no_examples["status"], "missing_oracle");
    assert_eq!(no_examples["summary"]["missing_oracle"], 5);
    assert_eq!(no_examples["summary"]["survived"], 0);
    let partial = challenge(ID, Some(ONE), &[], 5);
    assert_eq!(partial["review_required"], true);
    let relaxed = rows(&partial["mutations"])
        .iter()
        .find(|row| row["after"] == "<=")
        .unwrap();
    assert_eq!(relaxed["status"], "survived");
    assert_eq!(relaxed["comparisons"], 2);
    assert_eq!(relaxed["differences"], json!([]));
    let witness = &relaxed["analysis"]["witness"];
    assert_eq!(witness["before"], false);
    assert_eq!(witness["after"], true);
    assert!(witness["result"].as_u64().unwrap() < witness["inputs"][0].as_u64().unwrap());
}

#[test]
fn a_mutant_with_an_empty_domain_is_invalid_even_if_it_excludes_a_reviewed_input() {
    let source = format!("#[hax_lib::requires(x == 0)]\n{ID}");
    let report = challenge(&source, Some(ONE), &[], 8);
    let bad = rows(&report["mutations"])
        .iter()
        .find(|m| m["status"] == "invalid_edit")
        .unwrap();
    assert_eq!(bad["precondition"]["status"], "impossible");
    assert_eq!(bad["differences"][0]["inputs"], json!([0]));
    assert_eq!(report["summary"]["invalid_edit"], 1);
}

#[test]
fn dropping_a_short_circuit_guard_can_break_precondition_arithmetic() {
    let source = format!("#[hax_lib::requires(x != 0 && 10 / x == 1)]\n{ID}");
    let examples =
        r#"{"parameters":["x"],"allowed":[{"inputs":[10],"expected":10}],"rejected":[[0]]}"#;
    let report = challenge(&source, Some(examples), &[], 8);
    assert!(!has(
        rows(&report["original"]["checks"]),
        "status",
        "panics"
    ));
    let bad = rows(&report["mutations"])
        .iter()
        .find(|m| m["precondition"]["status"] == "panics")
        .unwrap();
    assert_eq!(bad["kind"], "drop_clause");
    assert_eq!(bad["status"], "invalid_edit");
    assert_eq!(bad["precondition"]["panics_on"][0]["value"], "0");
}

#[test]
fn a_real_or_possible_panic_is_not_a_surviving_contract() {
    let source = ID.replace("r == x", "r == 10 / x");
    let report = challenge(&source, None, &[], 8);
    assert_eq!(report["status"], "panics");
    assert_eq!(report["summary"]["survived"], 0);
    assert!(rows(&report["mutations"]).is_empty());
}

#[test]
fn absence_of_an_arithmetic_guard_witness_requires_a_complete_search() {
    let source = ID.replace("r == x", "!(x <= 127 && x * 2 == 7) || r == 7");
    let narrow = challenge(&source, Some(ONE), &[], 5);
    let checks = rows(&narrow["original"]["checks"]);
    assert!(has(checks, "status", "tautology"));
    assert!(has(checks, "status", "unreachable_guard"));
    assert!(has(rows(&narrow["mutations"]), "status", "equivalent"));
    let wide = challenge(&source.replace("u8", "u32"), Some(ONE), &[], 8);
    let checks = rows(&wide["original"]["checks"]);
    assert!(has(checks, "status", "bounded"));
    assert!(!has(checks, "status", "tautology"));
    assert!(!has(checks, "status", "unreachable_guard"));
    let replaced = rows(&wide["mutations"])
        .iter()
        .find(|m| m["kind"] == "replace_with_true")
        .unwrap();
    assert_eq!(replaced["status"], "bounded");
    assert!(replaced["reason"].as_str().unwrap().contains("no witness"));
}

#[test]
fn unsupported_rust_does_not_supply_a_verdict_or_execute_side_effects() {
    for source in [
        ID.replace("{ x }", "{ x.wrapping_add(0) }"),
        ID.replace("{ x }", "{ let y = x; y }"),
        ID.replace("r == x", "r == 256"),
        ID.replace("r == x", "r == unknown"),
        ID.replace("|r| r", "|x| x"),
        ID.lines().last().unwrap().to_owned(),
        format!("type u8 = u16;\n{ID}"),
        ID.replace(
            "{ x }",
            r#"{ std::fs::write("changed", "oops").unwrap(); x }"#,
        ),
    ] {
        let report = challenge(&source, None, &[], 8);
        assert_eq!(report["status"], "unsupported", "{source}");
        assert_eq!(report["summary"]["survived"], 0);
        assert_eq!(report["summary"]["detected"], 0);
    }
}

#[test]
fn a_preexisting_domain_error_is_not_a_new_loss() {
    let source = format!("#[hax_lib::requires(x < 10)]\n{ID}");
    let data = r#"{"parameters":["x"],"allowed":[{"inputs":[10],"expected":10}],"rejected":[[9]]}"#;
    let report = challenge(&source, Some(data), &[], 8);
    let cases = rows(&report["original"]["examples"]);
    assert_eq!(cases[0]["findings"], json!(["allowed_input_excluded"]));
    assert_eq!(cases[0]["actual"], Value::Null);
    assert_eq!(cases[1]["findings"], json!(["rejected_input_admitted"]));
    for mutation in rows(&report["mutations"]) {
        assert!(!has(
            rows(&mutation["differences"]),
            "reason",
            "lost_allowed_input"
        ));
        if mutation["contract"] == "ensures" {
            assert_eq!(mutation["status"], "missing_oracle");
        }
    }
}

#[test]
fn malformed_or_inconsistent_reviews_never_become_survivors() {
    for data in [
        "{}".to_owned(),
        ONE.replace("\"x\"", "\"y\""),
        ONE.replace("[0]", "[true]"),
        ONE.replace("[0]", "[0,1]"),
        ONE.replace("[0]", "[-1]"),
        ONE.replace("[0]", "[256]"),
        ONE.replace("[1]", "[256]"),
        ONE.replace("[1]", "[0]"),
        ONE.replace("[1]", "[1,1]"),
        ONE.replace("[]", "[[0]]"),
        ONE.replace("\"expected\":0", "\"expected\":false"),
        ONE.replace("\"expected\":0", "\"expected\":0,\"expected\":0"),
        ONE.replace("\"forbidden\"", "\"forbiden\""),
    ] {
        let report = challenge(ID, Some(&data), &[], 2);
        assert_eq!(report["status"], "input_error");
        assert!(rows(&report["mutations"]).is_empty());
    }
}

#[test]
fn invalid_flags_and_ambiguous_selections_are_input_errors() {
    for flags in [
        &["--timeout", "0"][..],
        &["--timeout", "86401"],
        &["--function", "pick", "--function", "other"],
        &["--json"],
        &["--write"],
        &["--examples", "--timeout"],
        &["--examples", "absent.json"],
        &["--function", "--json"],
    ] {
        assert_eq!(challenge(ID, None, flags, 2)["status"], "input_error");
    }
    assert_eq!(
        challenge(WEAK, Some(REFUND), &[], 2)["status"],
        "input_error"
    );
    assert_eq!(
        challenge("fn broken(", None, &[], 2)["status"],
        "input_error"
    );
}

#[test]
fn patches_distinguish_duplicate_clauses_and_leave_other_bytes_intact() {
    let duplicate = ID.replace("r == x", "(r == x) && (r == x)");
    let file = format!(
        "\u{feff}// 🦀\r\n{}\r\n/// non-ASCII 한글\r\n{}\r\n#[cfg(test)] mod tests {{ #[test] fn unchanged() {{ assert_eq!(super::ident(0), 0); }} }}",
        MINIMUM.replace('\n', "\r\n"),
        duplicate.replace('\n', "\r\n")
    );
    let report = challenge(&file, Some(ONE), &["--function", "ident"], 5);
    let edits = rows(&report["mutations"]);
    let dropped: Vec<_> = edits
        .iter()
        .filter(|m| m["kind"] == "drop_clause")
        .collect();
    assert_eq!(dropped.len(), 2);
    assert_ne!(dropped[0]["start"], dropped[1]["start"]);
    let lower = file.find("#[hax_lib::ensures(|r| (r == x)").unwrap();
    let upper = file.find("fn ident").unwrap();
    for edit in edits {
        assert!(edit["start"].as_u64().unwrap() >= lower as u64);
        assert!(edit["end"].as_u64().unwrap() <= upper as u64);
        if edit["kind"] == "drop_clause" {
            assert_eq!(edit["status"], "equivalent");
        }
    }
}

#[test]
fn boolean_examples_and_checked_arithmetic_follow_scalar_rust() {
    let source = "#[hax_lib::ensures(|r| r == !x)] fn flip(x:bool) -> bool { !x }";
    let examples = r#"{"parameters":["x"],"allowed":[
        {"inputs":[false],"expected":true,"forbidden":[false]},
        {"inputs":[true],"expected":false,"forbidden":[true]}],"rejected":[]}"#;
    let report = challenge(source, Some(examples), &[], 0);
    assert_eq!(report["original"]["examples"][0]["actual"], true);
    assert_eq!(report["original"]["examples"][1]["actual"], false);
    let source = ID.replace("r == x", "r >= x").replace("{ x }", "{ x + 1 }");
    let examples = r#"{"parameters":["x"],"allowed":[
        {"inputs":[254],"expected":255},{"inputs":[255],"expected":255}],"rejected":[]}"#;
    let report = challenge(&source, Some(examples), &[], 5);
    let cases = rows(&report["original"]["examples"]);
    assert_eq!(cases[0]["actual"], 255);
    assert_eq!(cases[1]["actual"], Value::Null);
    assert_eq!(cases[1]["findings"], json!(["implementation_panics"]));
}

#[test]
fn a_dead_if_arm_and_a_live_guard_have_different_evidence() {
    let source = "#[hax_lib::requires(x < 10)]
        #[hax_lib::ensures(|r| if x < 11 { r == x } else { r > x })]
        fn pick(x:u8) -> u8 { x }";
    let report = challenge(source, Some(ONE), &[], 5);
    let checks = rows(&report["original"]["checks"]);
    let good = checks
        .iter()
        .find(|c| c["status"] == "reachable_guard")
        .unwrap();
    assert_eq!(good["when"], true);
    assert!(good["witness"]["inputs"][0].as_u64().unwrap() < 10);
    let dead = checks
        .iter()
        .find(|c| c["status"] == "unreachable_guard")
        .unwrap();
    assert_eq!(dead["expression"], "x < 11");
    assert_eq!(dead["when"], false);
    assert_eq!(dead["path"], "x < 10");
    assert!(dead.get("witness").is_none());
}

#[test]
fn help_and_text_describe_scope_without_executing_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let help = cli(root).arg("--help").output().unwrap();
    assert!(help.status.success());
    let help = String::from_utf8(help.stdout).unwrap();
    assert!(help.contains("--examples"));
    assert!(help.contains("No result is a proof."));
    fs::write(root.join("--json"), WEAK).unwrap();
    fs::write(root.join("oracle.json"), REFUND).unwrap();
    let text = cli(root)
        .args([
            "--function",
            "refund_zero",
            "--examples",
            "oracle.json",
            "--",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(text.status.code(), Some(5));
    let text = String::from_utf8(text.stdout).unwrap();
    assert!(text.contains("verified=false"));
    assert!(text.contains("expected=100 actual=0"));
    assert!(text.contains("wrong_result"));
}

#[test]
fn checked_literals_preserve_the_full_integer_width_and_short_circuiting() {
    let source = "#[hax_lib::ensures(|r| r == (if x == 0 { 0 } else { 100 / x }))]
        fn ratio(x: u64) -> u64 { if x == 0 { 0 } else { 100 / x } }";
    let cases = r#"{"parameters":["x"],"allowed":[
        {"inputs":[0],"expected":0,"forbidden":[1]},
        {"inputs":[3],"expected":33,"forbidden":[32]},
        {"inputs":[18446744073709551615],"expected":0,"forbidden":[1]}
    ],"rejected":[]}"#;
    let report = challenge(source, Some(cases), &[], 0);
    for row in rows(&report["original"]["examples"]) {
        let x = row["inputs"][0].as_u64().unwrap();
        assert_eq!(row["actual"], 100u64.checked_div(x).unwrap_or(0));
        assert_eq!(row["actual_accepted"], true);
    }
}

#[test]
fn a_passing_body_can_still_admit_a_wrong_return() {
    let accepted = ID.replace("r == x", "r <= x");
    let cases = r#"{"parameters":["x"],"allowed":[
        {"inputs":[7],"expected":7,"forbidden":[6,8]}
    ],"rejected":[]}"#;
    let report = challenge(&accepted, Some(cases), &[], 5);
    let row = &report["original"]["examples"][0];
    assert_eq!(row["actual"], 7);
    assert_eq!(row["findings"], json!(["forbidden_result_accepted"]));
    assert_eq!(row["forbidden"][0]["accepted"], true);
    assert_eq!(row["forbidden"][1]["accepted"], false);
    let replace = rows(&report["mutations"])
        .iter()
        .find(|e| e["kind"] == "replace_with_true")
        .unwrap();
    assert_eq!(rows(&replace["differences"]).len(), 1);
    assert_eq!(replace["differences"][0]["result"], 8);
}

#[test]
fn no_admitted_result_differs_from_a_tautology_or_unreachable_guard() {
    let source = ID.replace("r == x", "r != r && r == x");
    let report = challenge(&source, Some(ONE), &[], 5);
    let checks = rows(&report["original"]["checks"]);
    assert!(has(checks, "status", "impossible_result"));
    assert!(has(checks, "status", "unreachable_clause"));
    assert!(!has(checks, "status", "tautology"));
    assert_eq!(
        report["original"]["examples"][0]["expected_accepted"],
        false
    );
    assert_eq!(report["summary"]["example_findings"], 2);
    assert_eq!(report["summary"]["impossible_results"], 1);
}

#[test]
fn an_equivalent_boundary_edit_alone_does_not_call_for_review() {
    let source = format!("#[hax_lib::requires(x > 0)]\n{ID}");
    let examples = r#"{"parameters":["x"],"allowed":[
        {"inputs":[1],"expected":1,"forbidden":[0,2]},
        {"inputs":[255],"expected":255,"forbidden":[254]}
    ],"rejected":[[0]]}"#;
    let report = challenge(&source, Some(examples), &[], 0);
    assert_eq!(report["summary"]["equivalent"], 1);
    assert_eq!(report["summary"]["survived"], 0);
    assert_eq!(report["review_required"], false);
    let same = rows(&report["mutations"])
        .iter()
        .find(|m| m["status"] == "equivalent")
        .unwrap();
    assert_eq!(same["after"], "(x > 0) && x != 0");
}

#[test]
fn narrowing_a_strict_bound_can_remove_the_last_valid_byte() {
    let examples = r#"{"parameters":["x"],"allowed":[
        {"inputs":[254],"expected":254,"forbidden":[253,255]}],"rejected":[[255]]}"#;
    for pre in ["x < 255", "0xffu8 > x"] {
        let source = format!("#[hax_lib::requires({pre})]\n{ID}");
        let report = challenge(&source, Some(examples), &[], 5);
        let lost = rows(&report["mutations"])
            .iter()
            .find(|m| m["after"].as_str().unwrap().starts_with("254"))
            .unwrap();
        assert_eq!(lost["kind"], "narrow_domain");
        assert_eq!(lost["status"], "detected");
        assert_eq!(lost["differences"][0]["reason"], "lost_allowed_input");
        assert_eq!(lost["differences"][0]["inputs"], json!([254]));
        assert_eq!(lost["analysis"]["witness"]["inputs"], json!([254]));
    }
}

#[test]
fn a_result_binder_never_becomes_an_input_to_the_body() {
    for body in ["r", "unknown", "if x > 0 { unused } else { 0 }"] {
        let source = ID.replace("{ x }", &format!("{{ {body} }}"));
        let report = challenge(&source, Some(ONE), &[], 8);
        assert_eq!(report["status"], "unsupported");
        assert_eq!(report["summary"]["findings"], 0);
        assert_eq!(report["summary"]["attempted"], 0);
    }
}

#[test]
fn a_blocked_selection_keeps_the_scan_diagnostics() {
    let source = ID.replace("{ x }", "{ x.wrapping_add(0) }");
    let report = challenge(&source, Some(ONE), &[], 8);
    assert_eq!(report["status"], "unsupported");
    let scan = &report["original"];
    assert!(!rows(&scan["blockers"]).is_empty());
    assert_eq!(scan["excluded"][0]["name"], "ident");
    assert_eq!(scan["excluded"][0]["explicit_contract"], true);
    assert!(!scan["excluded"][0]["reason"].as_str().unwrap().is_empty());
}
