//! Feed CLI-shaped evidence through the installed workflow. Keep the
//! subprocess status independent of the JSON and include private strings.
use super::*;

fn campaign(status: &str, code: i32, outcomes: &[&str]) -> Value {
    let mut row = mutation(status, code, outcomes);
    row.as_object_mut().unwrap().remove("incremental");
    row["scope"]["workspace"] = json!(true);
    for edit in row["mutants"].as_array_mut().unwrap() {
        edit.as_object_mut().unwrap().remove("suggestion");
    }
    row
}

fn fault() -> Value {
    let mut row = passing_fault();
    row.as_object_mut().unwrap().remove("incremental");
    row["summary"].as_object_mut().unwrap().extend(
        json!({"found":1, "eligible":1, "reached":1, "tested":1, "planned":2, "interrupted":0,
               "remaining":0, "unobserved":0, "skipped_by_reason":{}})
        .as_object()
        .unwrap()
        .clone(),
    );
    row["observations"][0]["calls_sha256"] = json!("c".repeat(64));
    row["remaining"] = json!([]);
    row["unobserved"] = json!([]);
    row["timed_out"] = json!(false);
    row["resume"] = Value::Null;
    row["timing"] = json!({"elapsed_ms":10, "attempt_ms":[3,4]});
    row
}

fn suite(method: &str) -> Value {
    let proof = method == "lean";
    let status = if proof { "verified" } else { "tested" };
    let mut target = json!({
        "name":"private", "line":2, "start":11, "end":32, "status":status,
        "property":"panic_freedom", "classes":[], "methods":[], "missing":[], "failure":null, "reason":null
    });
    if !proof {
        target["methods"] = json!([{"name":method,"inputs":2,"status":"passed","attempts":2,
            "filtered":0,"duplicates":0,"reason":null}]);
    }
    if method == "pbt" {
        target["classes"] = json!(["other"]);
    }
    if method == "dst" {
        target["property"] = json!("model");
        target["dst"] = json!({"protocol":1,"engine":"model","name":"private","status":"sampled","inputs":2,
            "attempts":2,"rejected":0,"duplicates":0,"probes":0,"paths":4,"samples":2,"steps":8,
            "interrupted":false,"interruption":null,"exhausted":false,"failures":0,"failure":null,"error":null});
    }
    json!({
        "status":status, "exit_code":if proof {0} else {6}, "verified":proof, "file_verified":false,
        "version":env!("CARGO_PKG_VERSION"), "scope":"file", "seed":0, "edition":"2021",
        "elapsed_ms":10, "path":"private.rs", "error":null, "targets":[target]
    })
}

fn method(status: &str, code: i32, counts: [usize; 4], evidence: Value) -> Value {
    let [passed, failed, incomplete, skipped] = counts;
    json!({
        "status":status,"exit_code":code,"timed_out":code == 124, "elapsed_ms":if evidence.is_null() {0} else {10},
        "passed":passed,"failed":failed,"incomplete":incomplete,"skipped":skipped,
        "reasons":if matches!(code, 0|6) {vec![]} else {vec!["private"]},
        "evidence":if evidence.is_null() {vec![]} else {vec![evidence]}
    })
}

fn report() -> Value {
    let id = "a".repeat(64);
    let units = [
        ("lean", "private".to_owned()),
        ("pbt", "private".to_owned()),
        ("dst", "private".to_owned()),
        ("fault", "original".to_owned()),
        ("fault", format!("{id} observe")),
        ("fault", format!("{id} 1 fail")),
        ("fault", format!("{id} 1 lose-response")),
        ("mutate", "0".repeat(64)),
    ]
    .map(|(method, name)| json!({"method":method,"name":name,"status":"executed"}));
    json!({
        "command":"check","schema":"verificable.check.v1","version":env!("CARGO_PKG_VERSION"),
        "scope":"diff","status":"tested","exit_code":6,"limit":5,"timeout_seconds":900,
        "verified":false,"file_verified":false,"timed_out":false,"elapsed_ms":70,"cases":null,"seed":null,
        "cargo":{"status":"passed","exit_code":0,"tests":2,"ignored":1,"failed_tests":[],"elapsed_ms":12},
        "methods":{
            "proof":method("verified",0,[1,0,0,0],suite("lean")),
            "property":method("tested",6,[1,0,0,0],suite("pbt")),
            "simulation":method("tested",6,[1,0,0,0],suite("dst")),
            "fault":method("tested",6,[2,0,0,0],fault()),
            "mutation":method("caught",0,[1,0,0,0],campaign("caught",0,&["caught"]))
        },
        "incremental":{"schema":1,"mode":"reuse","executed":units.len(),"stored":units.len(),
            "reused":0,"bypassed":0,"truncated":false,"replayed_now":1,"reused_theorems":0,"units":units}
    })
}

fn omit_units(report: &mut Value, methods: &[&str]) {
    let info = &mut report["incremental"];
    let units = info["units"].as_array_mut().unwrap();
    units.retain(|unit| !methods.contains(&unit["method"].as_str().unwrap()));
    info["executed"] = json!(units.len());
    info["stored"] = json!(0);
    if methods.contains(&"lean") {
        info["replayed_now"] = json!(0);
    }
}

fn outcome(report: &mut Value, status: &str, code: i32) {
    report["status"] = json!(status);
    report["exit_code"] = json!(code);
}

#[test]
fn one_sample_lists_the_five_results_and_reuses_only_within_its_own_cache() {
    let mut job = Job::with_args(&["--check"]);
    let runner = job.runner.path();
    let bin = runner.join("bin");
    let outputs = runner.join("outputs");
    tool(
        &bin,
        "cargo.entries",
        r#"
        echo '{"schema":1}' > "$VERIFICABLE_INCREMENTAL_DIR/$(printf '%064x' 42).json""#,
    );
    let mut data = report();
    let summary = job.sample("check", 6, &data.to_string(), true, "Checks reused: 0");
    for line in [
        "Cargo tests: passed (12 ms) | tests: 2 | ignored: 1 | failed: 0",
        "Proof | verified | 1 | 0 | 0 | 0 | 10",
        "Property | tested | 1 | 0 | 0 | 0 | 10",
        "Simulation | tested | 1 | 0 | 0 | 0 | 10",
        "Fault | tested | 2 | 0 | 0 | 0 | 10",
        "Mutation | caught | 1 | 0 | 0 | 0 | 10",
    ] {
        assert!(summary.contains(line), "{summary}");
    }
    let calls = fs::read_to_string(bin.join("cargo.calls")).unwrap();
    assert_eq!(calls.matches("verificable check --in-diff").count(), 1);
    assert_eq!(calls.matches("install --locked").count(), 2);
    assert!(calls.contains("cargo-mutants"));
    let patch = fs::read_to_string(bin.join("cargo.patch")).unwrap();
    assert!(
        patch.contains("+++ b/src/lib.rs") && patch.contains("+++ b/member/src/bin/private.rs")
    );
    assert!(!patch.contains("tests/other.rs"));
    assert_eq!(fs::read_to_string(&outputs).unwrap(), "save=true\n");
    assert!(runner.join("verificable-incremental-check").is_dir());
    assert!(!runner.join("verificable-incremental-mutate").exists());

    data["incremental"]["units"][7]["status"] = json!("reused");
    data["incremental"]["executed"] = json!(7);
    data["incremental"]["stored"] = json!(7);
    data["incremental"]["reused"] = json!(1);
    job.cache_allowed = false;
    job.sample("check", 6, &data.to_string(), false, "inconsistent");
    job.cache_allowed = true;
    job.sample("check", 6, &data.to_string(), true, "Checks reused: 1");
    job.base = job.head.clone();
    job.sample("check", 0, "", true, "Zero attempts. No result.");
    assert!(fs::read(bin.join("cargo.calls")).unwrap().is_empty());
}

#[test]
fn missing_tools_and_unsupported_targets_do_not_promote_other_methods() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    let mut proof = suite("lean");
    outcome(&mut proof, "incomplete", 8);
    proof["verified"] = json!(false);
    proof["targets"][0]["status"] = json!("proof_required");
    proof["targets"][0]["reason"] = json!("cargo-hax is missing. Run cargo verificable doctor");
    data["methods"]["proof"] = method("skipped", 8, [0, 0, 0, 1], proof);
    let mut property = suite("pbt");
    outcome(&mut property, "input_error", 2);
    property["targets"][0]["methods"] = json!([]);
    property["targets"][0]["classes"] = json!([]);
    property["targets"][0]["status"] = json!("unsupported");
    property["targets"][0]["reason"] = json!("private");
    data["methods"]["property"] = method("skipped", 8, [0, 0, 0, 1], property);
    data["methods"]["simulation"] = absent("skipped", 8, "no eligible targets in scope");
    omit_units(&mut data, &["lean", "pbt", "dst"]);
    outcome(&mut data, "incomplete", 8);
    let summary = job.sample(
        "check",
        8,
        &data.to_string(),
        false,
        "Proof tools unavailable.",
    );
    for line in [
        "Proof | skipped | 0 | 0 | 0 | 1",
        "Property | skipped | 0 | 0 | 0 | 1",
        "Unsupported targets.",
        "Simulation | skipped | 0 | 0 | 0 | 0",
        "Fault | tested | 2",
        "Mutation | caught | 1",
    ] {
        assert!(summary.contains(line), "{summary}");
    }

    let mut unavailable = campaign("tool_error", 3, &[]);
    unavailable["backend"] = Value::Null;
    unavailable["baseline"] = Value::Null;
    unavailable["error"] = json!("private");
    data["methods"]["mutation"] = method("tool_error", 3, [0, 0, 1, 0], unavailable);
    omit_units(&mut data, &["mutate"]);
    outcome(&mut data, "tool_error", 3);
    fs::write(job.runner.path().join("bin/cargo.no-mutants"), "").unwrap();
    let summary = job.sample(
        "check",
        3,
        &data.to_string(),
        false,
        "cargo-mutants unavailable.",
    );
    assert!(summary.contains("Mutation | tool error | 0 | 0 | 1 | 0"));
    assert!(summary.contains("cargo-mutants installation failed."));
    assert!(summary.contains("Fault | tested | 2"));
}

#[test]
fn passing_inputs_do_not_replace_a_required_miri_run() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    let mut property = suite("pbt");
    outcome(&mut property, "incomplete", 8);
    let target = &mut property["targets"][0];
    target["classes"] = json!(["unsafe"]);
    target["status"] = json!("incomplete");
    target["missing"] = json!(["miri"]);
    target["methods"].as_array_mut().unwrap().push(json!({
        "name":"miri","inputs":0,"status":"missing","reason":"Miri is not installed. private"
    }));
    data["methods"]["property"] = method("incomplete", 8, [0, 0, 1, 0], property);
    outcome(&mut data, "incomplete", 8);
    let summary = job.sample("check", 8, &data.to_string(), false, "Miri unavailable.");
    assert!(summary.contains("Property | incomplete | 0 | 0 | 1 | 0"));
}

#[test]
fn no_eligible_fault_sites_cannot_be_counted_as_an_attempt() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    let mut empty = fault();
    outcome(&mut empty, "incomplete", 8);
    for count in empty["summary"].as_object_mut().unwrap().values_mut() {
        if count.is_number() {
            *count = json!(0);
        }
    }
    empty["summary"]["incomplete"] = json!(1);
    empty["notes"] = json!(["no eligible fault sites"]);
    empty["original_tests"] = json!(0);
    for key in ["sites", "observations", "attempts"] {
        empty[key] = json!([]);
    }
    empty["timing"]["attempt_ms"] = json!([]);
    data["methods"]["fault"] = method("incomplete", 8, [0, 0, 1, 0], empty);
    omit_units(&mut data, &["fault"]);
    outcome(&mut data, "incomplete", 8);
    job.sample(
        "check",
        8,
        &data.to_string(),
        false,
        "Zero fault points selected.",
    );
    let fault = &mut data["methods"]["fault"];
    fault["status"] = json!("skipped");
    fault["reasons"] = json!(["no eligible targets in scope"]);
    fault["incomplete"] = json!(0);
    job.sample(
        "check",
        8,
        &data.to_string(),
        false,
        "Fault | skipped | 0 | 0 | 0 | 0",
    );
    data["methods"]["fault"]["passed"] = json!(1);
    job.sample("check", 8, &data.to_string(), false, "inconsistent");
}

fn absent(status: &str, code: i32, reason: &str) -> Value {
    let mut result = method(status, code, [0; 4], Value::Null);
    result["reasons"] = json!([reason]);
    result
}

#[test]
fn baseline_failure_or_timeout_stops_all_five_without_counting_targets() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    omit_units(&mut data, &["lean", "pbt", "dst", "mutate", "fault"]);
    for m in data["methods"].as_object_mut().unwrap().values_mut() {
        *m = absent("skipped", 8, "cargo test did not pass");
    }
    for (status, code, expected) in [
        ("failed", 7, "Failure observed."),
        ("tool_error", 3, "Disk full."),
        ("timeout", 124, "Timed out."),
    ] {
        let mut bad = data.clone();
        outcome(&mut bad, status, code);
        bad["timed_out"] = json!(code == 124);
        let cargo = &mut bad["cargo"];
        if code == 7 {
            cargo["failed_tests"] = json!(["private"]);
        } else {
            *cargo = json!({"reason":"private", "elapsed_ms":50});
            if code == 3 {
                cargo["cause"] = json!("disk_full");
            }
        }
        outcome(cargo, status, code);
        let summary = job.sample("check", code, &bad.to_string(), false, expected);
        assert_eq!(
            summary
                .matches(" | skipped | 0 | 0 | 0 | 0 | 0 | Cargo tests did not pass.")
                .count(),
            5
        );
        bad["methods"]["property"] = method("tested", 6, [1, 0, 0, 0], suite("pbt"));
        job.sample("check", code, &bad.to_string(), false, "inconsistent");
    }
}

fn interrupted_fault() -> Value {
    let mut row = fault();
    outcome(&mut row, "failed", 7);
    row["timed_out"] = json!(true);
    row["notes"] = json!(["private"]);
    row["attempts"][0]["status"] = json!("failed");
    row["attempts"][0]["failed_tests"] = json!(["private"]);
    row["attempts"][1]["status"] = json!("interrupted");
    row["remaining"] = json!([{"id":"a".repeat(64),"nth":1,"action":"lose-response"}]);
    for (field, count) in [
        ("passed", 0),
        ("failed", 1),
        ("interrupted", 1),
        ("incomplete", 1),
        ("injected", 1),
        ("remaining", 1),
    ] {
        row["summary"][field] = json!(count);
    }
    row
}

#[test]
fn failure_before_deadline_wins_and_pending_work_is_not_a_second_attempt() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    outcome(&mut data, "failed", 7);
    data["timed_out"] = json!(true);
    data["elapsed_ms"] = json!(900_001);
    data["methods"]["fault"] = method("failed", 7, [0, 1, 1, 1], interrupted_fault());
    data["methods"]["fault"]["timed_out"] = json!(true);
    data["methods"]["mutation"] = absent("timeout", 124, "no time left in the shared budget");
    omit_units(&mut data, &["mutate"]);
    let summary = job.sample(
        "check",
        7,
        &data.to_string(),
        false,
        "Failure observed. Timed out.",
    );
    assert!(summary.contains("Fault | failed | 0 | 1 | 1 | 1"));
    assert!(summary.contains("Pending: 1"));
    assert!(summary.contains("Mutation | timeout | 0 | 0 | 0 | 0"));
    for (path, wrong) in [
        ("/timed_out", json!(false)),
        ("/methods/fault/timed_out", json!(false)),
        ("/methods/fault/evidence/0/remaining/0/nth", json!(2)),
        ("/methods/fault/evidence/0/summary/interrupted", json!(0)),
        ("/methods/fault/evidence/0/summary/planned", json!(3)),
        (
            "/methods/fault/evidence/0/attempts/0/failed_tests",
            json!([]),
        ),
        ("/methods/mutation/skipped", json!(1)),
    ] {
        let mut bad = data.clone();
        *bad.pointer_mut(path).unwrap() = wrong;
        job.sample("check", 7, &bad.to_string(), false, "inconsistent");
    }
    outcome(&mut data, "timeout", 124);
    job.sample("check", 124, &data.to_string(), false, "inconsistent");
}

#[test]
fn missed_mutation_survives_a_timeout_during_the_next_edit() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    let mut row = campaign("timeout", 124, &["missed", "timeout", "not_run"]);
    row["error"] = json!("private");
    data["methods"]["mutation"] = method("failed", 7, [0, 1, 1, 1], row);
    data["methods"]["mutation"]["timed_out"] = json!(true);
    outcome(&mut data, "failed", 7);
    data["timed_out"] = json!(true);
    data["elapsed_ms"] = json!(900_010);
    for n in 1..=2 {
        data["incremental"]["units"]
            .as_array_mut()
            .unwrap()
            .push(json!({"method":"mutate","name":format!("{n:064x}"),"status":"executed"}));
    }
    data["incremental"]["executed"] = json!(10);
    let summary = job.sample(
        "check",
        7,
        &data.to_string(),
        false,
        "Failure observed. Timed out.",
    );
    assert!(summary.contains("Mutation | failed | 0 | 1 | 1 | 1"));
    assert!(summary.contains("Not run: 1"));
}

#[test]
fn diagnostics_are_bounded_labels_and_never_replace_execution_evidence() {
    let job = Job::new();
    let mut fault = interrupted_fault();
    fault["incremental"] = incremental("fault", "executed");
    let summary = job.sample(
        "fault",
        7,
        &fault.to_string(),
        false,
        "Fault failure observed. Timed out.",
    );
    assert!(summary.contains("interrupted: 1") && summary.contains("planned: 2"));
    outcome(&mut fault, "error", 3);
    fault["timed_out"] = json!(false);
    fault["cause"] = json!("disk_full");
    fault["resume"] = json!({
        "schema":1, "restored_attempts":0, "checkpointed":true,
        "workspace_sha256":"1".repeat(64),"scope_sha256":"2".repeat(64),"inventory_sha256":"3".repeat(64)
    });
    let summary = job.sample(
        "fault",
        3,
        &fault.to_string(),
        false,
        "Tool error. Disk full.",
    );
    assert!(summary.contains("failed: 1") && summary.contains("incomplete: 1"));
    fault["resume"]["restored_attempts"] = json!(1);
    job.sample("fault", 3, &fault.to_string(), false, "inconsistent");

    for (cause, expected) in [
        ("disk_full", "Disk full."),
        ("offline_dependency", "Offline dependency unavailable."),
        ("lockfile", "Lockfile error."),
        ("unknown", "Unknown Cargo build error."),
        ("private", "inconsistent"),
    ] {
        let mut row = mutation("tool_error", 3, &["error"]);
        row["cause"] = json!(cause);
        row["mutants"][0]["cause"] = json!(cause);
        job.sample("mutate", 3, &row.to_string(), false, expected);
    }
    let mut row = mutation("caught", 0, &["caught"]);
    row["mutants"][0]["cause"] = json!("disk_full");
    job.sample("mutate", 0, &row.to_string(), false, "inconsistent");
    let mut row = passing_fault();
    row["cause"] = json!("lockfile");
    job.sample("fault", 6, &row.to_string(), false, "inconsistent");
}

#[test]
fn reject_invalid_scope_budgets_statuses_and_conflicting_nested_evidence() {
    let job = Job::with_args(&["--check"]);
    let valid = report();
    for (path, wrong) in [
        ("/schema", json!("verificable.check.v2")),
        ("/version", json!("0.1.0")),
        ("/command", json!("mutate")),
        ("/scope", json!("workspace")),
        ("/limit", json!(6)),
        ("/timeout_seconds", json!(180)),
        ("/cases", json!(1)),
        ("/seed", json!(0)),
        ("/status", json!("verified")),
        ("/verified", json!(true)),
        ("/file_verified", json!(true)),
        ("/elapsed_ms", json!(1)),
        ("/timed_out", json!(0)),
        ("/cargo/failed_tests", json!(["private"])),
        ("/methods/proof/evidence", json!([])),
        ("/methods/proof/reasons", json!(["private"])),
        (
            "/methods/proof/evidence/0/targets/0/status",
            json!("tested"),
        ),
        ("/methods/proof/evidence/0/verified", json!(false)),
        (
            "/methods/proof/evidence/0/targets/0/property",
            json!("model"),
        ),
        ("/methods/property/passed", json!(true)),
        (
            "/methods/property/evidence/0/targets/0/classes",
            json!(["unsafe"]),
        ),
        (
            "/methods/property/evidence/0/targets/0/methods/0/duplicates",
            json!(1),
        ),
        (
            "/methods/property/evidence/0/targets/0/missing",
            json!(["pbt"]),
        ),
        (
            "/methods/property/evidence/0/targets/0/methods/0/inputs",
            json!(0),
        ),
        (
            "/methods/property/evidence/0/targets/0/failure",
            json!({"kind":"private"}),
        ),
        (
            "/methods/property/evidence/0/error",
            json!({"kind":"tool","message":"private"}),
        ),
        (
            "/methods/simulation/evidence/0/targets/0/dst/engine",
            json!("threads"),
        ),
        (
            "/methods/simulation/evidence/0/targets/0/dst/interrupted",
            json!(true),
        ),
        (
            "/methods/simulation/evidence/0/targets/0/dst/inputs",
            json!(1),
        ),
        (
            "/methods/simulation/evidence/0/targets/0/dst/paths",
            json!(0),
        ),
        (
            "/methods/simulation/evidence/0/targets/0/dst/rejected",
            json!(1),
        ),
        ("/methods/fault/skipped", json!(1)),
        ("/methods/fault/evidence/0/summary/eligible", json!(0)),
        ("/methods/fault/evidence/0/summary/reached", json!(false)),
        ("/methods/fault/evidence/0/summary/tested", json!(0)),
        (
            "/methods/fault/evidence/0/summary/skipped_by_reason",
            json!({"private":1}),
        ),
        ("/methods/fault/evidence/0/unobserved", json!(["private"])),
        (
            "/methods/fault/evidence/0/timing/attempt_ms",
            json!([null, 4]),
        ),
        ("/methods/fault/evidence/0/attempts/1/nth", json!(2)),
        ("/methods/mutation/evidence/0/scope/workspace", json!(false)),
        ("/methods/mutation/evidence/0/selection/diff", json!(false)),
        ("/methods/mutation/evidence/0/selection/limit", json!(3)),
        (
            "/methods/mutation/evidence/0/mutants/0/failed_tests",
            json!([]),
        ),
        ("/incremental/replayed_now", json!(0)),
        ("/incremental/truncated", json!(true)),
        ("/incremental/units/0/method", json!("check")),
        ("/incremental/units/7/name", json!("private")),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(path).unwrap() = wrong;
        let summary = job.sample("check", 6, &bad.to_string(), false, "inconsistent");
        assert!(!summary.contains("Proof | verified"), "{path}");
    }
    let mut missing = valid.clone();
    missing["methods"]
        .as_object_mut()
        .unwrap()
        .remove("simulation");
    job.sample("check", 6, &missing.to_string(), false, "inconsistent");
    let mut extra = valid.clone();
    extra["methods"]["mutation"]["evidence"][0]["mutants"][0]["suggestion"] =
        json!({"status":"confirmed"});
    job.sample("check", 6, &extra.to_string(), false, "inconsistent");
    for (key, value) in [
        ("error", json!("private")),
        ("verified", json!(true)),
        ("file_verified", json!(true)),
    ] {
        let mut bad = valid.clone();
        bad["methods"]["fault"]["evidence"][0][key] = value;
        job.sample("check", 6, &bad.to_string(), false, "inconsistent");
    }
    let text = valid.to_string();
    job.sample("check", 7, &text, false, "inconsistent");
    job.sample(
        "check",
        6,
        &text.replacen('{', r#"{"status":"private","#, 1),
        false,
        "inconsistent",
    );
    job.sample("check", 124, "", false, "Timed out.");
}

#[test]
fn open_goals_and_workspace_discovery_errors_are_not_proofs() {
    let job = Job::with_args(&["--check"]);
    let mut data = report();
    let mut proof = suite("lean");
    outcome(&mut proof, "open_goals", 1);
    proof["verified"] = json!(false);
    proof["targets"][0]["status"] = json!("open_goals");
    proof["error"] = json!({"kind":"open_goals","message":"private"});
    proof["open_obligations"] = json!(["private"]);
    data["methods"]["proof"] = method("open_goals", 1, [0, 0, 1, 0], proof);
    data["incremental"]["replayed_now"] = json!(0);
    outcome(&mut data, "open_goals", 1);
    let summary = job.sample("check", 1, &data.to_string(), false, "Open proof goals.");
    assert!(summary.contains("Proof | open goals | 0 | 0 | 1 | 0"));
    assert!(summary.contains("Mutation | caught | 1"));

    outcome(&mut data, "input_error", 2);
    omit_units(&mut data, &["lean", "pbt", "dst", "mutate", "fault"]);
    for name in ["proof", "property", "simulation"] {
        let error = json!({"error":{"kind":"input","message":"private"}});
        data["methods"][name] = method("input_error", 2, [0, 0, 1, 0], error);
        data["methods"][name]["elapsed_ms"] = json!(0);
    }
    for name in ["fault", "mutation"] {
        data["methods"][name] = absent("input_error", 2, "patch does not match current source");
    }
    let summary = job.sample("check", 2, &data.to_string(), false, "Input rejected.");
    assert_eq!(summary.matches("Workspace or patch error.").count(), 3);
    assert_eq!(summary.matches("Patch mismatch.").count(), 2);
}

#[test]
fn report_size_limit_includes_ignored_whitespace() {
    let job = Job::with_args(&["--check"]);
    let data = report().to_string();
    let padding = 32 * 1024 * 1024 - data.len();
    for (bytes, valid, message) in [
        (padding, true, "Checks reused: 0"),
        (padding + 1, false, "inconsistent"),
    ] {
        tool(
            &job.runner.path().join("bin"),
            "cargo.entries",
            &format!("printf '%{bytes}s' ''"),
        );
        job.sample("check", 6, &data, valid, message);
    }
}
