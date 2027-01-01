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
        "property":"panic_freedom", "classes":[], "methods":[], "missing":[], "failure":null, "reason":null,
        "requires":false, "generation":null
    });
    if !proof {
        target["methods"] = json!([{"name":method,"inputs":2,"status":"passed","attempts":2,
            "exhaustive":method == "pbt","filtered":0,"duplicates":0,"guided":0,"unchecked":0,"reason":null}]);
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
        "elapsed_ms":10, "path":format!("src/private_{method}.rs"), "error":null, "targets":[target]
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

fn cacheable_job() -> Job {
    let job = Job::with_args(&["--check"]);
    tool(
        &job.runner.path().join("bin"),
        "cargo.entries",
        r#"echo '{"schema":1}' > "$VERIFICABLE_INCREMENTAL_DIR/$(printf '%064x' 42).json""#,
    );
    job
}

#[test]
fn a_rust_2018_proof_cannot_pass_or_save_results() {
    let job = cacheable_job();
    let mut data = report();
    data["methods"]["proof"]["evidence"][0]["edition"] = json!("2018");
    job.sample("check", 6, &data.to_string(), false, "inconsistent");
    data["methods"]["proof"]["evidence"][0]["edition"] = json!("2024");
    data["methods"]["property"]["evidence"][0]["edition"] = json!("2018");
    job.sample("check", 6, &data.to_string(), true, "Proof | verified | 1");
    let mut conflict = data.clone();
    conflict["methods"]["property"]["evidence"][0]["path"] =
        data["methods"]["proof"]["evidence"][0]["path"].clone();
    job.sample("check", 6, &conflict.to_string(), false, "inconsistent");

    let mut proof = suite("lean");
    outcome(&mut proof, "input_error", 2);
    proof["edition"] = json!("2018");
    proof["verified"] = json!(false);
    proof["error"] = json!({"kind":"input", "message":"private"});
    proof["targets"][0]["status"] = json!("proof_required");
    proof["targets"][0]["reason"] = json!("private");
    data["methods"]["proof"] = method("input_error", 2, [0, 0, 1, 0], proof);
    outcome(&mut data, "input_error", 2);
    omit_units(&mut data, &["lean"]);
    let summary = job.sample(
        "check",
        2,
        &data.to_string(),
        false,
        "Proof | input error | 0 | 0 | 1 | 0",
    );
    assert!(summary.contains("Property | tested | 1"));
}

#[test]
fn a_short_sample_cannot_pass_or_save_results() {
    let job = cacheable_job();
    for (inputs, exhaustive, valid) in [
        (1, json!(false), false),
        (999, json!(false), false),
        (1000, json!(false), true),
        (1, json!(true), true),
        (1, json!(1), false),
        (1000, Value::Null, false),
    ] {
        let mut data = report();
        let pbt = &mut data["methods"]["property"]["evidence"][0]["targets"][0]["methods"][0];
        pbt["exhaustive"] = exhaustive;
        pbt["inputs"] = json!(inputs);
        pbt["attempts"] = json!(inputs);
        let message = if valid {
            "Property | tested | 1"
        } else {
            "inconsistent"
        };
        job.sample("check", 6, &data.to_string(), valid, message);
    }
    let mut data = report();
    let pbt = &mut data["methods"]["property"]["evidence"][0]["targets"][0]["methods"][0];
    pbt.as_object_mut().unwrap().remove("exhaustive");
    job.sample("check", 6, &data.to_string(), false, "inconsistent");
}

#[test]
fn input_budgets_distinguish_filtered_enumerations_miri_and_registered_tokio() {
    let job = cacheable_job();
    let mut data = report();
    let t = &mut data["methods"]["property"]["evidence"][0]["targets"][0];
    t["classes"] = json!(["unsafe"]);
    t["requires"] = json!(true);
    t["generation"] = json!("filter");
    t["methods"][0]["inputs"] = json!(1);
    t["methods"][0]["attempts"] = json!(65536);
    t["methods"][0]["filtered"] = json!(65535);
    t["methods"].as_array_mut().unwrap().push(json!({
        "name":"miri","status":"passed","inputs":1,"attempts":0,"reason":null
    }));
    let suite = &mut data["methods"]["simulation"]["evidence"][0];
    suite["seed"] = json!(42);
    let t = &mut suite["targets"][0];
    t["property"] = json!("tokio");
    t["methods"][0]["name"] = json!("pbt");
    t["dst"].as_object_mut().unwrap().extend(
        json!({
            "engine":"tokio","paths":0,"samples":0,"steps":0,"seed":42,
            "schedule_controlled":false,"replay_mode":"input_only","replay_outcome":null
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    job.sample(
        "check",
        6,
        &data.to_string(),
        true,
        "Simulation | tested | 1",
    );
    let mut hosts = data.clone();
    let scenario = &mut hosts["methods"]["simulation"]["evidence"][0]["targets"][0];
    scenario["property"] = json!("turmoil");
    scenario["methods"][0]["name"] = json!("dst");
    scenario["dst"]["engine"] = json!("turmoil");
    job.sample(
        "check",
        6,
        &hosts.to_string(),
        true,
        "Simulation | tested | 1",
    );
    for (field, bad) in [
        ("steps", json!(1)),
        ("paths", json!(1)),
        ("schedule_controlled", json!(true)),
    ] {
        let mut edited = hosts.clone();
        edited["methods"]["simulation"]["evidence"][0]["targets"][0]["dst"][field] = bad;
        job.sample("check", 6, &edited.to_string(), false, "inconsistent");
    }
    for (path, wrong) in [
        ("/requires", json!(false)),
        ("/methods/0/exhaustive", json!(false)),
        ("/methods/0/guided", json!(1)),
        ("/methods/0/unchecked", json!(1)),
        ("/methods/1/inputs", json!(0)),
    ] {
        let mut invalid = data.clone();
        let t = &mut invalid["methods"]["property"]["evidence"][0]["targets"][0];
        *t.pointer_mut(path).unwrap() = wrong;
        job.sample("check", 6, &invalid.to_string(), false, "inconsistent");
    }
}

#[test]
fn real_rust_2018_enumeration_sampling_and_counterexample_survive_the_workflow() {
    use std::env;

    let mut job = Job::with_args(&["--check"]);
    let root = job.repo.path();
    fs::write(root.join("Cargo.toml"), MANIFEST.replace("2021", "2018")).unwrap();
    fs::remove_file(root.join("member/src/bin/private.rs")).unwrap();
    job.prepare_campaign(
        "pub fn small(n:i8)->i8 { n >> 1 }\n\
         pub fn large(n:i32)->i32 { n >> 1 }\n\
         pub fn broken(n:i8)->i8 { n + 1 }\n\
         #[test] fn smoke() { assert_eq!(small(2),1); }\n",
    );
    // Only mutation discovery is a stand-in. Cargo, test generation, failure
    // replay, check's JSON and the workflow reporter all run locally.
    let runner = job.runner.path();
    tool(
        runner,
        "cargo-mutants",
        r#"
        case "$*" in
          "mutants --version") echo 'cargo-mutants 27.1.0' ;;
          "mutants --list --json --no-config"*) echo '[]' ;;
          *) exit 1 ;;
        esac"#,
    );
    let path = env::var_os("PATH").unwrap();
    let path = env::join_paths(
        [runner.to_owned()]
            .into_iter()
            .chain(env::split_paths(&path)),
    )
    .unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(job.repo.path())
        .env_remove("VERIFICABLE_CHECK_ACTIVE")
        .env_remove("CARGO_TARGET_DIR")
        .env("CARGO_NET_OFFLINE", "true")
        .env("VERIFICABLE_INCREMENTAL_DIR", runner.join("receipts"))
        .env("PATH", path)
        .args(["verificable", "check", "--in-diff"])
        .arg(runner.join("source.diff"))
        .args([
            "--limit",
            "5",
            "--timeout",
            "900",
            "--incremental",
            "--json",
        ])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    let data: Value = serde_json::from_slice(&output.stdout).unwrap();
    let row = &data["methods"]["property"]["evidence"][0];
    assert_eq!(row["edition"], "2018");
    let targets = &row["targets"];
    assert_eq!(targets[0]["methods"][0]["exhaustive"], true);
    assert_eq!(targets[0]["methods"][0]["inputs"], 256);
    assert_eq!(targets[1]["methods"][0]["exhaustive"], false);
    assert_eq!(targets[1]["methods"][0]["inputs"], 1000);
    assert_eq!(targets[2]["failure"]["reproduced"], true);
    assert_eq!(targets[2]["failure"]["input"]["n"], "127");
    let raw = std::str::from_utf8(&output.stdout).unwrap();
    let summary = job.sample("check", 7, raw, false, "Property | failed | 2 | 1 | 0 | 1");
    assert!(summary.contains("Mutation | skipped") && !summary.contains("broken"));
}

#[test]
fn one_sample_lists_the_five_results_and_reuses_only_within_its_own_cache() {
    let mut job = cacheable_job();
    let runner = job.runner.path();
    let bin = runner.join("bin");
    let outputs = runner.join("outputs");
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
    proof["edition"] = json!("2018");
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
fn changed_files_outside_discovery_are_skipped_by_both_source_checks() {
    let job = cacheable_job();
    let mut data = report();
    let reason = "changed Rust source outside project discovery";
    let skipped = json!({"path":"member/src/private.rs", "status":"skipped", "reason":reason, "elapsed_ms":0});
    outcome(&mut data, "incomplete", 8);
    for name in ["proof", "property"] {
        let m = &mut data["methods"][name];
        outcome(m, "incomplete", 8);
        m["skipped"] = json!(1);
        m["reasons"] = json!([reason]);
        m["evidence"].as_array_mut().unwrap().push(skipped.clone());
    }
    let summary = job.sample(
        "check",
        8,
        &data.to_string(),
        false,
        "Proof | incomplete | 1 | 0 | 0 | 1",
    );
    assert!(summary.contains("Property | incomplete | 1 | 0 | 0 | 1"));
    assert_eq!(
        summary
            .matches("Changed files outside project discovery.")
            .count(),
        2
    );
    for (path, wrong) in [
        ("/methods/proof/skipped", json!(0)),
        ("/methods/property/reasons", json!(["private"])),
        ("/methods/property/evidence/1/path", json!("src/other.rs")),
        ("/methods/proof/evidence/1/reason", json!("private")),
        ("/methods/proof/evidence/1/elapsed_ms", json!(false)),
    ] {
        let mut invalid = data.clone();
        *invalid.pointer_mut(path).unwrap() = wrong;
        job.sample("check", 8, &invalid.to_string(), false, "inconsistent");
    }
    for name in ["proof", "property"] {
        let m = &mut data["methods"][name];
        *m = method("skipped", 8, [0, 0, 0, 1], skipped.clone());
        m["elapsed_ms"] = json!(0);
        m["reasons"] = json!([reason]);
    }
    omit_units(&mut data, &["lean", "pbt"]);
    job.sample(
        "check",
        8,
        &data.to_string(),
        false,
        "Property | skipped | 0 | 0 | 0 | 1",
    );
    for name in ["proof", "property"] {
        let m = &mut data["methods"][name];
        m["skipped"] = json!(2);
        m["evidence"].as_array_mut().unwrap().push(skipped.clone());
    }
    job.sample("check", 8, &data.to_string(), false, "inconsistent");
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
fn a_reproduced_native_failure_survives_a_later_miri_timeout_or_tool_error() {
    let job = cacheable_job();
    for (code, status, kind, run, detail) in [
        (124, "timeout", "timeout", "timeout", "Timed out."),
        (3, "tool_error", "tool", "missing", "Tool error."),
    ] {
        let timeout = code == 124;
        let mut file = suite("pbt");
        outcome(&mut file, status, code);
        file["error"] = json!({"kind":kind,"stage":"miri","message":"private"});
        let t = &mut file["targets"][0];
        t["classes"] = json!(["unsafe"]);
        t["status"] = json!(if timeout { "timeout" } else { "failed" });
        t["missing"] = json!(["miri"]);
        t["methods"][0]["status"] = json!("failed");
        t["methods"][0]["exhaustive"] = json!(false);
        t["methods"].as_array_mut().unwrap().push(json!({
            "name":"miri","inputs":0,"status":run,"reason":"private"
        }));
        t["failure"] = json!({"kind":"function_panicked","method":"pbt","reproduced":true});
        let mut data = report();
        outcome(&mut data, "failed", 7);
        data["timed_out"] = json!(timeout);
        let property = &mut data["methods"]["property"];
        *property = method("failed", 7, [0, 1, 0, 0], file);
        property["timed_out"] = json!(timeout);
        let summary = job.sample(
            "check",
            7,
            &data.to_string(),
            false,
            "Property | failed | 0 | 1 | 0 | 0",
        );
        assert!(summary.contains(detail) && summary.contains("Failure observed."));
        if timeout {
            let mut bad = data.clone();
            bad["methods"]["property"]["timed_out"] = json!(false);
            job.sample("check", 7, &bad.to_string(), false, "inconsistent");
            let mut bad = data.clone();
            bad["methods"]["property"]["evidence"][0]["targets"][0]["status"] = json!("failed");
            job.sample("check", 7, &bad.to_string(), false, "inconsistent");
        } else {
            data["methods"]["property"]["evidence"][0]["targets"][0]["status"] =
                json!("incomplete");
            job.sample(
                "check",
                7,
                &data.to_string(),
                false,
                "Property | failed | 0 | 1 | 0 | 0",
            );
        }
        let t = &mut data["methods"]["property"]["evidence"][0]["targets"][0];
        t["failure"]["reproduced"] = json!(false);
        job.sample("check", 7, &data.to_string(), false, "inconsistent");
        outcome(&mut data, status, code);
        let property = &mut data["methods"]["property"];
        outcome(property, status, code);
        property["failed"] = json!(0);
        property["incomplete"] = json!(1);
        let expected = format!("Property | {} | 0 | 0 | 1 | 0", status.replace('_', " "));
        job.sample("check", code, &data.to_string(), false, &expected);
    }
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
    let mut row = passing_fault();
    row["schema"] = json!("verificable.mutate.v1");
    row["command"] = json!("mutate");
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
        ("/methods/proof/evidence/0/seed", json!(false)),
        (
            "/methods/proof/evidence/0/targets/0/property",
            json!("model"),
        ),
        ("/methods/property/passed", json!(true)),
        ("/methods/property/evidence/0/seed", json!(1)),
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
        ("/incremental/units/1/name", json!("wrong")),
        ("/incremental/units/7/name", json!("private")),
    ] {
        let mut bad = valid.clone();
        *bad.pointer_mut(path).unwrap() = wrong;
        let summary = job.sample("check", 6, &bad.to_string(), false, "inconsistent");
        assert!(!summary.contains("Proof | verified"), "{path}");
    }
    let mut missing = valid.clone();
    omit_units(&mut missing, &["pbt"]);
    job.sample("check", 6, &missing.to_string(), false, "inconsistent");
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
    let mut missing = valid.clone();
    let stats = missing["methods"]["fault"]["evidence"][0]["summary"]
        .as_object_mut()
        .unwrap();
    stats.remove("planned");
    stats.remove("interrupted");
    job.sample("check", 6, &missing.to_string(), false, "inconsistent");
    for (name, key, value) in [
        ("proof", "schema", json!("verificable.check.v1")),
        ("property", "incremental", incremental("pbt", "executed")),
        ("fault", "schema", json!("verificable.mutate.v1")),
        ("fault", "command", json!("check")),
        ("fault", "error", json!("private")),
        ("fault", "verified", json!(true)),
        ("fault", "file_verified", json!(true)),
    ] {
        let mut bad = valid.clone();
        bad["methods"][name]["evidence"][0][key] = value;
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
