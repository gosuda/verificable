//! Read saved reports with no project, no executable search path and no writes.
#[path = "evidence/objectives.rs"]
mod objectives;

use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};

const CLI: &str = env!("CARGO_BIN_EXE_cargo-verificable");
const POLICY: &str = include_str!("../examples/evidence/native/policy.json");

fn digest(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut out = String::new();
    for byte in Sha256::digest(bytes) {
        write!(out, "{byte:02x}").unwrap();
    }
    out
}

fn run(args: &[&str], bytes: &[u8]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let mut child = Command::new(CLI)
        .args(["verificable", "evidence"])
        .args(args)
        .arg("-")
        .env("PATH", "")
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(bytes);
    let output = child.wait_with_output().unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    output
}

fn read(output: Output) -> Value {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    let evidence: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(evidence["schema"], "verificable.evidence.v1");
    assert!(evidence.get("verified").is_none());
    evidence
}

fn convert(report: &Value) -> Value {
    read(run(&[], report.to_string().as_bytes()))
}

fn rejected(output: Output) {
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE"));
}

fn invalid(report: &Value) {
    rejected(run(&[], report.to_string().as_bytes()));
}

#[test]
fn named_proof_has_a_local_reference_without_inventing_a_file_or_revision() {
    let evidence = read(run(&["--json"], POLICY.as_bytes()));
    assert_eq!(evidence["report"]["sha256"], digest(POLICY.as_bytes()));
    assert_eq!(evidence["report"]["exit_code"], 0);
    assert_eq!(evidence["context"]["revision"], Value::Null);
    let proof = &evidence["records"][0];
    assert_eq!(proof["method"], "proof");
    assert_eq!(proof["pointer"], "/targets/0");
    assert_eq!(proof["subject"]["edition"], "2024");
    assert_eq!(proof["subject"]["file_id"], Value::Null);
    assert_eq!(proof["counts"]["replayed"], 1);
    assert_eq!(proof["denominators"]["replayed"], 1);
    assert!(!evidence.to_string().contains("refund"));
}

#[test]
fn proof_labels_alone_cannot_establish_a_theorem() {
    for (field, value) in [
        ("/targets/0/name", json!("other")),
        ("/theorems/0/name", json!("subject.WRONG.spec.proof")),
        ("/theorems/0/correspondence/body", json!("unknown")),
        ("/theorems/0/axioms", json!(["sorryAx"])),
        ("/rungs/0", json!("unknown")),
        ("/strict", json!(true)),
        ("/theorems/0/mode", json!("panic-freedom")),
        ("/theorems", json!([])),
        ("/replayed", json!(0)),
        ("/exit_code", json!(4)),
        ("/file_verified", json!(true)),
        ("/edition", json!("2018")),
    ] {
        let mut report: Value = serde_json::from_str(POLICY).unwrap();
        *report.pointer_mut(field).unwrap() = value;
        invalid(&report);
    }
}

#[test]
fn real_file_result_keeps_a_missing_proof_and_its_exit_code() {
    let native = Command::new(CLI)
        .args(["test", "--json", "cases/packet.rs"])
        .env("VERIFICABLE_INCREMENTAL", "off")
        .output()
        .unwrap();
    assert_eq!(native.status.code(), Some(8));
    let evidence = read(run(&[], &native.stdout));
    assert_eq!(evidence["report"]["exit_code"], 8);
    let records = evidence["records"].as_array().unwrap();
    assert!(!records.is_empty());
    assert!(records.iter().all(|r| r["status"] == "proof_required"));
}

const HISTORY: &str = include_str!("../examples/evidence/native/history.json");
const PBT: &str = include_str!("../examples/evidence/native/pbt.json");
const MUTATION: &str = include_str!("../examples/evidence/native/mutation.json");
const FAULT: &str = include_str!("../examples/evidence/native/fault.json");
const CHECK: &str = include_str!("../examples/evidence/native/check.json");

fn native(text: &str) -> Value {
    serde_json::from_str(text).unwrap()
}

fn row<'a>(document: &'a Value, pointer: &str) -> &'a Value {
    document["records"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["pointer"] == pointer)
        .unwrap()
}

#[test]
fn errors_never_publish_arguments_or_a_partial_prefix() {
    for args in [
        &["--fresh"][..],
        &["--incremental"],
        &["--json", "--json"],
        &["--include-private", "--include-private"],
        &["--unknown", "PRIVATE"],
        &["--context"],
        &["--context", "--include-private"],
        &["other.json"],
    ] {
        rejected(run(args, POLICY.as_bytes()));
    }
    for bad in [
        &POLICY.as_bytes()[..POLICY.len() / 2],
        b"{\"input\":\"PRIVATE\"}",
        b"{\"schema\":\"verificable.evidence.v2\"}",
        b"[]",
        b"\xff",
        POLICY
            .replace(
                "\"verified\": true",
                "\"verified\": false, \"verifi\\u0065d\": true",
            )
            .as_bytes(),
        POLICY
            .replace("\"goals\": 10", "\"goals\": 0, \"goals\": 10")
            .as_bytes(),
        format!("{POLICY}{{}}").as_bytes(),
    ] {
        rejected(run(&[], bad));
    }
    let mut report = native(POLICY);
    report["schema"] = json!("verificable.proof.v99");
    invalid(&report);
    report.as_object_mut().unwrap().remove("schema");
    report["seed"] = json!(0);
    invalid(&report);
    let mut bytes = POLICY.as_bytes().to_vec();
    bytes.resize(16 * 1024 * 1024 + 1, b' ');
    rejected(run(&[], &bytes));
}

#[test]
fn contexts_bind_exact_bytes_and_keep_unknown_identity_separate() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("context.json");
    let args = ["--context", path.to_str().unwrap()];
    let mut ctx = json!({"report_sha256":digest(POLICY.as_bytes()),"file":"/PRIVATE/path/refund.rs",
        "source_sha256":"a".repeat(64),"build_sha256":"b".repeat(64),"requirement":"REFUND-1",
        "project":"refund","model":"scalar-v1","revision":"r1","tools":{"rustc":"1.100.1"}});
    fs::write(&path, ctx.to_string()).unwrap();
    let result = read(run(&args, POLICY.as_bytes()));
    assert!(!result.to_string().contains("PRIVATE"));
    assert_eq!(result["context"]["tools"]["verificable"], "0.7.0");
    assert_eq!(result["records"][0]["subject"]["boundary"], "model");
    assert_eq!(
        result["records"][0]["subject"]["file_id"],
        digest(b"/PRIVATE/path/refund.rs")
    );
    assert!(
        result["records"][0]["uncovered"]
            .as_array()
            .unwrap()
            .contains(&json!("implementation"))
    );
    rejected(run(&args, format!("{POLICY} ").as_bytes()));
    for (name, value) in [
        ("record", json!("/PRIVATE/file")),
        ("source_sha256", json!("abc")),
        ("revision", json!("")),
        ("tools", json!({"verificable":"0.0.1"})),
        ("command", json!("touch PRIVATE")),
    ] {
        let mut changed = ctx.clone();
        changed[name] = value;
        fs::write(&path, changed.to_string()).unwrap();
        rejected(run(&args, POLICY.as_bytes()));
    }
    ctx["report_sha256"] = json!(digest(HISTORY.as_bytes()));
    fs::write(&path, ctx.to_string()).unwrap();
    rejected(run(&args, HISTORY.as_bytes()));
}

#[test]
fn batch_failure_and_partial_replay_do_not_imply_whole_file_success() {
    let mut proof = native(POLICY);
    proof["status"] = json!("partial");
    proof["scope"] = json!("partial");
    proof["exit_code"] = json!(4);
    proof["verified"] = json!(false);
    proof["error"] = json!({"kind":"verification"});
    proof["excluded"] = json!([{"kind":"function","name":"PRIVATE","reason":"PRIVATE"}]);
    invalid(&proof);
    proof["error"] = json!({"kind":"partial","message":"PRIVATE"});
    let doc = convert(&proof);
    let item = row(&doc, "/targets/0");
    assert_eq!(item["status"], "partial");
    assert_eq!(item["counts"]["replayed"], 1);
    assert_eq!(item["counts"]["excluded"], 1);
    assert!(!doc.to_string().contains("PRIVATE"));
    proof["replayed"] = json!(0);
    proof["theorems"] = json!([]);
    proof["rungs"] = json!([]);
    proof["open_goals"] = json!({"origin":"unknown","obligations":[]});
    for (code, status, kind) in [
        (1, "open_goals", "open_goals"),
        (3, "tool_error", "tool"),
        (124, "timeout", "timeout"),
    ] {
        proof["status"] = json!(status);
        proof["exit_code"] = json!(code);
        proof["error"]["kind"] = json!(kind);
        let doc = convert(&proof);
        assert_eq!(row(&doc, "")["status"], status);
        assert_eq!(row(&doc, "/targets/0")["status"], "inconclusive");
        assert_eq!(doc["report"]["exit_code"], code);
    }
}

#[test]
fn passing_properties_never_fill_a_proof_gap_or_cover_a_missing_method() {
    let mut pbt = native(PBT);
    let doc = convert(&pbt);
    let item = row(&doc, "/targets/0/methods/0");
    assert_eq!(item["method"], "pbt");
    assert_eq!(item["counts"]["inputs"], 16);
    assert_eq!(item["denominators"]["inputs"], 18);
    assert!(
        item["uncovered"]
            .as_array()
            .unwrap()
            .contains(&json!("proof"))
    );
    pbt["targets"][0]["classes"] = json!(["unsafe"]);
    invalid(&pbt);
    let mut miri = pbt["targets"][0]["methods"][0].clone();
    miri["name"] = json!("miri");
    miri["status"] = json!("missing");
    miri["inputs"] = json!(0);
    pbt["targets"][0]["methods"]
        .as_array_mut()
        .unwrap()
        .push(miri);
    pbt["targets"][0]["missing"] = json!(["miri"]);
    invalid(&pbt);
    pbt["status"] = json!("incomplete");
    pbt["exit_code"] = json!(8);
    pbt["targets"][0]["status"] = json!("incomplete");
    let doc = convert(&pbt);
    assert_eq!(row(&doc, "/targets/0/methods/0")["status"], "passed");
    assert_eq!(row(&doc, "/targets/0/methods/1")["status"], "missing");
    pbt["targets"][0]["status"] = json!("timeout");
    pbt["targets"][0]["methods"][0]["status"] = json!("failed");
    pbt["targets"][0]["methods"][1]["status"] = json!("timeout");
    pbt["targets"][0]["failure"] = json!({"method":"pbt","kind":"function_panicked","reproduced":true,
        "replay":"v1-PRIVATE","order":[],"input":{"secret":"PRIVATE"},"message":"PRIVATE"});
    pbt["status"] = json!("timeout");
    pbt["exit_code"] = json!(124);
    let doc = convert(&pbt);
    assert_eq!(
        row(&doc, "/targets/0/methods/0")["replay"]["reproduced"],
        true
    );
    assert_eq!(row(&doc, "/targets/0/methods/1")["status"], "timeout");
    assert!(!doc.to_string().contains("PRIVATE"));
    pbt["targets"][0]["status"] = json!("verified");
    invalid(&pbt);
}

const DST_ROW: &str = "/files/1/targets/0/methods/0";

#[test]
fn refund_violation_preserves_decisions_and_observations_without_publishing_values() {
    let mut history = native(HISTORY);
    history["files"][1]["path"] = json!("/PRIVATE/full/path");
    let target = &mut history["files"][1]["targets"][0];
    target["failure"]["message"] = json!("PRIVATE");
    target["notes"] = json!(["PRIVATE"]);
    target["dst"]["failure"]["reason"] = json!("PRIVATE");
    target["dst"]["failure"]["command"] = json!("/usr/bin/touch PRIVATE");
    let token = target["failure"]["replay"].clone();
    let doc = convert(&history);
    let item = row(&doc, DST_ROW);
    assert_eq!(item["status"], "failed");
    assert_eq!(item["counts"]["failures"], 6);
    assert_eq!(item["denominators"]["failures"], 10);
    assert_eq!(item["replay"]["mode"], "controlled_path");
    assert_eq!(item["replay"]["decisions"], true);
    assert_eq!(item["replay"]["observations"], true);
    assert_eq!(item["replay"]["available"], true);
    assert!(item.get("private").is_none());
    let text = doc.to_string();
    for hidden in [
        "PRIVATE",
        "7000",
        "Decision",
        "balance",
        token.as_str().unwrap(),
    ] {
        assert!(!text.contains(hidden));
    }
    let private = read(run(&["--include-private"], history.to_string().as_bytes()));
    let payload = &row(&private, DST_ROW)["private"];
    assert_eq!(payload["replay"], token);
    assert_eq!(payload["input"], json!([10000, [7000, 7000]]));
    assert_eq!(
        payload["states"],
        history["files"][1]["targets"][0]["dst"]["failure"]["states"]
    );
    assert!(!private.to_string().contains("PRIVATE"));
    for (field, value) in [
        ("/dst/protocol", json!(2)),
        ("/dst/engine", json!("tokio")),
        ("/dst/replay_mode", json!("input_only")),
        ("/dst/schedule_controlled", json!(false)),
        ("/dst/name", json!("different")),
        ("/dst/paths", json!(0)),
        ("/dst/inputs", json!(0)),
        ("/failure/replay", json!("other")),
        ("/dst/failure/reproduced", json!(true)),
    ] {
        let mut broken = history.clone();
        *broken["files"][1]["targets"][0].pointer_mut(field).unwrap() = value;
        invalid(&broken);
    }
}

fn runtime(engine: &str, status: &str) -> Value {
    let mut report = native(HISTORY);
    let method = if engine == "tokio" { "pbt" } else { "dst" };
    let (target_status, result, code) = match status {
        "failed" => ("failed", "failed", 7),
        "sampled" => ("tested", "passed", 6),
        _ => ("incomplete", "missing", 8),
    };
    report["exit_code"] = json!(code);
    report["status"] = json!(target_status);
    let file = &mut report["files"][1];
    file["exit_code"] = json!(code);
    file["status"] = json!(target_status);
    let target = &mut file["targets"][0];
    target["status"] = json!(target_status);
    target["property"] = json!(engine);
    target["methods"][0]["name"] = json!(method);
    target["methods"][0]["status"] = json!(result);
    if result == "missing" {
        target["missing"] = json!([method]);
        target["methods"][0]["attempts"] = json!(0);
    }
    target["failure"]["method"] = json!(method);
    let dst = &mut target["dst"];
    dst["status"] = json!(status);
    dst["engine"] = json!(engine);
    dst["replay_mode"] = json!("input_only");
    dst["schedule_controlled"] = json!(false);
    dst["steps"] = json!(0);
    dst["paths"] = json!(0);
    dst["failures"] = json!(u8::from(status == "failed"));
    for key in ["seeded_starts", "seeded_samples"] {
        dst.as_object_mut().unwrap().remove(key);
    }
    for key in ["trace", "states", "schedule_seed"] {
        dst["failure"][key] = Value::Null;
    }
    if status != "failed" {
        dst["failure"] = Value::Null;
        if result == "missing" {
            dst["replay_outcome"] = json!("passed");
        }
        target["failure"] = Value::Null;
    }
    report
}

#[test]
fn real_tokio_and_turmoil_never_gain_a_schedule_or_a_proof_on_retry() {
    for engine in ["tokio", "turmoil"] {
        for status in ["failed", "sampled", "not_reproduced"] {
            let doc = convert(&runtime(engine, status));
            let item = row(&doc, DST_ROW);
            assert_eq!(item["subject"]["mode"], engine);
            assert_eq!(item["replay"]["mode"], "input_only");
            for key in ["decisions", "observations", "schedule_controlled"] {
                assert_eq!(item["replay"][key], false);
            }
            if status == "not_reproduced" {
                assert_eq!(item["target_status"], "incomplete");
                assert_eq!(item["replay"]["outcome"], "passed");
            }
        }
        for invalid_status in ["empty", "incomplete"] {
            invalid(&runtime(engine, invalid_status));
        }
        for (key, value) in [
            ("steps", json!(1)),
            ("samples", json!(1)),
            ("paths", json!(1)),
            ("schedule_controlled", json!(true)),
            ("replay_mode", json!("controlled_path")),
            ("status", json!("passed")),
        ] {
            let mut report = runtime(engine, "sampled");
            report["files"][1]["targets"][0]["dst"][key] = value;
            invalid(&report);
        }
        let mut bad = runtime(engine, "failed");
        bad["files"][1]["targets"][0]["dst"]["failure"]["states"] = json!("PRIVATE");
        invalid(&bad);
    }
}

#[test]
fn campaign_denominators_and_misses_survive_extra_observers() {
    let mut report = native(MUTATION);
    report["mutants"][0]["pbt"] = json!({"baseline":{"status":"passed","inputs":100,"edition":"2024"},
        "changed":{"status":"caught","inputs":4,"edition":"2024","reproduced":true,
        "property":"contracts","failure_kind":"ensures_violated","reason":"PRIVATE"}});
    report["mutants"][0]["lean"] = json!({"baseline":{"status":"passed","edition":"2024","replayed":1},
        "changed":{"status":"unproven","replayed":0,"review_required":true}});
    let doc = convert(&report);
    assert_eq!(row(&doc, "/mutants/0/pbt/changed")["status"], "caught");
    assert_eq!(row(&doc, "/mutants/0/lean/changed")["status"], "unproven");
    assert_eq!(row(&doc, "/mutants/0")["status"], "missed");
    assert_eq!(row(&doc, "")["counts"]["caught"], 1);
    assert_eq!(row(&doc, "")["denominators"]["caught"], 2);
    assert_eq!(doc["context"]["limits"]["limit"], 2);
    assert!(!doc.to_string().contains("PRIVATE"));
    for (field, value) in [("edition", json!("2021")), ("reproduced", json!(false))] {
        let mut broken = report.clone();
        broken["mutants"][0]["pbt"]["changed"][field] = value;
        invalid(&broken);
    }
    report["summary"]["caught"] = json!(2);
    invalid(&report);
    let mut fake = native(MUTATION);
    fake["status"] = json!("caught");
    fake["exit_code"] = json!(0);
    invalid(&fake);

    let mut fault = native(FAULT);
    let doc = convert(&fault);
    assert_eq!(doc["context"]["tools"], json!({}));
    assert_eq!(row(&doc, "")["counts"]["tested"], 1);
    assert_eq!(row(&doc, "")["denominators"]["tested"], 2);
    assert_eq!(row(&doc, "/observations/1")["status"], "not_reached");
    assert_eq!(row(&doc, "/attempts/0")["status"], "passed");
    fault["attempts"][0]["id"] = fault["observations"][1]["id"].clone();
    invalid(&fault);
    let mut bad = native(FAULT);
    bad["status"] = json!("tested");
    bad["exit_code"] = json!(6);
    invalid(&bad);
}

#[test]
fn check_preserves_all_five_methods_including_skips_and_native_exit_codes() {
    let mut report = native(CHECK);
    let doc = convert(&report);
    assert_eq!(doc["report"]["exit_code"], 7);
    assert_eq!(
        doc["context"]["limits"],
        json!({"cases":4,"timeout_seconds":120,"limit":2})
    );
    assert_eq!(row(&doc, "/methods/proof")["status"], "skipped");
    assert_eq!(row(&doc, "/methods/property")["status"], "incomplete");
    assert_eq!(row(&doc, "/methods/simulation")["status"], "skipped");
    assert_eq!(
        row(&doc, "/methods/mutation/evidence/0")["status"],
        "missed"
    );
    assert_eq!(row(&doc, "/methods/fault/evidence/0")["exit_code"], 8);
    report["methods"]["proof"]["status"] = json!("verified");
    report["methods"]["proof"]["exit_code"] = json!(0);
    invalid(&report);
    let mut report = native(CHECK);
    report["methods"]
        .as_object_mut()
        .unwrap()
        .remove("property");
    invalid(&report);
}

#[test]
fn committed_examples_round_trip_without_changing_the_input_or_its_references() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("examples/evidence");
    for (name, source, context) in [
        ("policy", "policy", true),
        ("model", "policy", true),
        ("changed", "policy", true),
        ("pbt", "pbt", true),
        ("history", "history", true),
        ("history-replay", "history-replay", true),
        ("tokio", "tokio", true),
        ("tokio-retry", "tokio-retry", true),
        ("mutation", "mutation", false),
        ("fault", "fault", false),
    ] {
        let path = root.join(format!("native/{source}.json"));
        let bytes = fs::read(&path).unwrap();
        let original: Value = serde_json::from_slice(&bytes).unwrap();
        let mut cli = Command::new(CLI);
        cli.arg("evidence").env("PATH", "");
        if context {
            cli.arg("--context")
                .arg(root.join(format!("contexts/{name}.json")));
        }
        let doc = read(cli.arg("--").arg(&path).output().unwrap());
        let mut expected =
            native(&fs::read_to_string(root.join(format!("fixtures/{name}.json"))).unwrap());
        expected["producer"]["version"] = json!(env!("CARGO_PKG_VERSION"));
        assert_eq!(doc, expected, "{name}");
        assert_eq!(doc["report"]["sha256"], digest(&bytes));
        assert_eq!(original["exit_code"], doc["report"]["exit_code"]);
        assert_eq!(fs::read(&path).unwrap(), bytes);
        let records = doc["records"].as_array().unwrap();
        assert_eq!(doc["report"]["record_count"], records.len());
        for r in records {
            let pointer = r["pointer"].as_str().unwrap();
            assert!(original.pointer(pointer).is_some(), "{name} {pointer}");
            assert!(r.get("private").is_none());
        }
    }
}

#[test]
fn check_requires_native_counts_and_the_same_producer_on_nested_reports() {
    for (pointer, replacement) in [
        ("/methods/property/passed", json!(1)),
        ("/methods/property/skipped", json!(0)),
        ("/methods/property/evidence/0/version", json!("0.1.0")),
        ("/methods/mutation/failed", json!(10)),
        ("/methods/mutation/evidence/0/version", json!("0.6.0")),
        ("/methods/fault/passed", json!(1)),
        ("/methods/fault/incomplete", json!(0)),
        ("/methods/proof/incomplete", json!(4)),
        ("/methods/simulation/skipped", json!(2)),
    ] {
        let mut report = native(CHECK);
        *report.pointer_mut(pointer).unwrap() = replacement;
        invalid(&report);
    }
    let mut report = native(HISTORY);
    report["files"][1]["schema"] = json!("test.v2");
    invalid(&report);
}

#[test]
fn inventory_retains_the_observed_build_and_source_without_a_project_proof() {
    let report = native(include_str!("../examples/evidence/native/inventory.json"));
    let doc = convert(&report);
    let fingerprints = &report["fingerprints"];
    assert_eq!(doc["context"]["build_sha256"], fingerprints["build_sha256"]);
    let target = row(&doc, "/items/0");
    assert_eq!(
        target["subject"]["source_sha256"],
        fingerprints["sources"]["src/lib.rs"]
    );
    assert_eq!(target["status"], "unsupported");
    assert_eq!(row(&doc, "")["counts"]["proved"], 0);
    assert_eq!(row(&doc, "")["denominators"]["proved"], 3);
    assert!(!doc.to_string().contains("src/lib.rs"));
    for (pointer, replacement) in [
        ("/build/edition", json!("2021")),
        ("/build/features", json!(["release"])),
        ("/fingerprints/sources/src~1lib.rs", json!("0".repeat(64))),
        ("/summary/proved", json!(1)),
        ("/project_verified", json!(true)),
    ] {
        let mut bad = report.clone();
        *bad.pointer_mut(pointer).unwrap() = replacement;
        invalid(&bad);
    }
    let mut bad = report;
    bad["required"] = json!([{"name":"nonexistent","status":"proved"}]);
    bad["required_met"] = json!(true);
    invalid(&bad);
}

#[test]
fn argument_and_read_failures_survive_each_native_adapter() {
    for (command, args) in [
        ("proof", &["--json", "PRIVATE.rs"][..]),
        ("test", &["test", "--json", "PRIVATE.rs"]),
        ("inventory", &["inventory", "--json", "--PRIVATE"]),
        ("mutate", &["mutate", "--json", "--PRIVATE"]),
        ("fault", &["fault", "--json", "--PRIVATE"]),
        ("check", &["check", "--json", "--PRIVATE"]),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let result = Command::new(CLI)
            .args(args)
            .current_dir(dir.path())
            .env("PATH", "")
            .env("VERIFICABLE_INCREMENTAL", "off")
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(2), "{command}");
        let doc = read(run(&[], &result.stdout));
        assert_eq!(doc["report"]["command"], command);
        assert_eq!(doc["report"]["exit_code"], 2);
        assert_eq!(doc["report"]["status"], "input_error");
        assert!(!doc.to_string().contains("PRIVATE"));
    }
}

#[test]
fn replay_reuses_a_path_or_an_input_without_erasing_the_original_outcome() {
    let retry = native(include_str!(
        "../examples/evidence/native/history-replay.json"
    ));
    let doc = convert(&retry);
    let pointer = "/files/0/targets/0/methods/0";
    let method = row(&doc, pointer);
    assert_eq!(method["replay"]["outcome"], "same_failure");
    assert_eq!(method["counts"]["paths"], 1);
    assert_eq!(method["counts"]["steps"], 7);
    assert_eq!(method["counts"]["attempts"], 0);
    let mut original = native(include_str!("../examples/evidence/native/tokio.json"));
    let token = original["files"][1]["targets"][0]["failure"]["replay"].clone();
    let doc = convert(&original);
    assert_eq!(row(&doc, DST_ROW)["replay"]["schedule_controlled"], false);
    assert!(!doc.to_string().contains(token.as_str().unwrap()));
    let private = read(run(&["--include-private"], original.to_string().as_bytes()));
    assert_eq!(row(&private, DST_ROW)["private"]["replay"], token);
    let retry = native(include_str!("../examples/evidence/native/tokio-retry.json"));
    let doc = convert(&retry);
    assert_eq!(doc["report"]["exit_code"], 8);
    let method = row(&doc, pointer);
    assert_eq!(method["replay"]["outcome"], "passed");
    assert_eq!(method["status"], "missing");
    assert_eq!(method["target_status"], "incomplete");
    assert_eq!(method["counts"]["paths"], 0);
    original["files"][1]["targets"][0]["failure"]["order"] = json!([1, 2]);
    invalid(&original);
}

#[test]
fn no_campaign_credit_for_a_missing_backend_or_duplicate_failure_labels() {
    let mut report = native(MUTATION);
    report["backend"] = Value::Null;
    invalid(&report);
    let mut report = native(MUTATION);
    report["mutants"][1]["failed_tests"] = json!([""]);
    invalid(&report);
    let mut report = native(MUTATION);
    report["mutants"][0]["id"] = report["mutants"][1]["id"].clone();
    invalid(&report);
    let mut report = native(MUTATION);
    report["status"] = json!("incomplete");
    report["exit_code"] = json!(8);
    invalid(&report);
    let mut report = native(FAULT);
    report["resume"]["restored_attempts"] = json!(3);
    invalid(&report);
}

#[test]
fn empty_recordings_and_cached_work_remain_distinct_from_fresh_observations() {
    let mut report = native(HISTORY);
    report["incremental"] = json!({
        "schema":1,"mode":"reuse","executed":0,"reused":1,"bypassed":0,"stored":0,
        "replayed_now":0,"reused_theorems":0,"truncated":true,"entries":[{"key":"PRIVATE"}]
    });
    let failure = &mut report["files"][1]["targets"][0]["dst"]["failure"];
    failure["trace"] = json!("[]");
    failure["states"] = json!("[]");
    let doc = convert(&report);
    let replay = &row(&doc, DST_ROW)["replay"];
    assert_eq!(replay["decisions"], false);
    assert_eq!(replay["observations"], false);
    assert_eq!(doc["report"]["incremental"]["reused"], 1);
    assert_eq!(doc["report"]["incremental"]["replayed_now"], 0);
    assert_eq!(doc["report"]["incremental"]["truncated"], true);
    assert!(!doc.to_string().contains("PRIVATE"));
    report["incremental"]["schema"] = json!(2);
    invalid(&report);
}

#[test]
fn interrupted_faults_stay_pending_without_counting_the_retry_twice() {
    let mut report = native(FAULT);
    let mut plan = report["attempts"][1].clone();
    plan.as_object_mut().unwrap().remove("status");
    report["attempts"][1]["status"] = json!("interrupted");
    report["remaining"] = json!([plan]);
    report["timed_out"] = json!(true);
    report["exit_code"] = json!(124);
    report["status"] = json!("timeout");
    for (key, n) in [
        ("interrupted", 1),
        ("remaining", 1),
        ("injected", 1),
        ("passed", 1),
        ("incomplete", 2),
    ] {
        report["summary"][key] = json!(n);
    }
    let doc = convert(&report);
    assert_eq!(row(&doc, "")["counts"]["planned"], 2);
    assert_eq!(row(&doc, "/attempts/1")["status"], "interrupted");
    assert_eq!(row(&doc, "/remaining/0")["status"], "not_run");
    report["remaining"][0]["action"] = json!("fail");
    invalid(&report);
}

#[test]
fn incomplete_coverage_retains_measured_totals_and_unreached_calls() {
    let mut report = native(PBT);
    report["check_calls"] = json!(true);
    report["targets"][0]["calls"] = json!([{"callee":"PRIVATE","visits":5},{"visits":0}]);
    report["code_coverage"] = json!({
        "status":"incomplete", "reason":"PRIVATE", "methods":["pbt"],
        "lines":{"covered":3,"total":4}, "regions":{"covered":4,"total":5},
        "excluded":["shrinking","replay","miri","dst"]
    });
    let doc = convert(&report);
    let coverage = row(&doc, "/code_coverage");
    assert_eq!(coverage["status"], "incomplete");
    assert_eq!(coverage["counts"]["lines"], 3);
    assert_eq!(coverage["denominators"]["lines"], 4);
    let method = row(&doc, "/targets/0/methods/0");
    assert_eq!(method["counts"]["visited_calls"], 1);
    assert_eq!(method["denominators"]["visited_calls"], 2);
    assert!(!doc.to_string().contains("PRIVATE"));
    report["code_coverage"]["regions"] = Value::Null;
    invalid(&report);
    report["code_coverage"]["lines"] = Value::Null;
    let doc = convert(&report);
    assert_eq!(row(&doc, "/code_coverage")["counts"], json!({}));
}

#[test]
fn a_regression_proposal_does_not_expose_or_run_its_source_or_command() {
    let mut report = native(MUTATION);
    report["mutants"][0]["suggestion"] = json!({
        "status":"confirmed","input":{"x":"9_PRIVATE"},"original_inputs":256,
        "original_passes":2,"mutant_failures":2,"seed":0,
        "basis":{"file":"src/lib.rs","expression":"PRIVATE source"},
        "command":"touch PRIVATE", "code":"PRIVATE test"
    });
    let doc = convert(&report);
    assert!(!doc.to_string().contains("PRIVATE"));
    assert_eq!(row(&doc, "/mutants/0")["status"], "missed");
    let doc = read(run(&["--include-private"], report.to_string().as_bytes()));
    let proposal = row(&doc, "/mutants/0/suggestion");
    assert_eq!(proposal["private"]["input"]["x"], "9_PRIVATE");
    assert_eq!(proposal["counts"]["mutant_failures"], 2);
    assert!(!doc.to_string().contains("touch PRIVATE"));
    assert!(!doc.to_string().contains("PRIVATE test"));
    assert!(!doc.to_string().contains("PRIVATE source"));
    report["mutants"][0]["suggestion"]["mutant_failures"] = json!(0);
    invalid(&report);
}
