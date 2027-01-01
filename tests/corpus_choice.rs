//! Select only confirmed witnesses from an unmodified multiple failure report.
use serde_json::{Value, json};
use std::{fs, path::Path, process::Command};
use verificable::testing::Tester;

const BROKEN: &str = r#"
#[hax_lib::ensures(|result| result == x)]
pub fn classify(x: u8) -> u8 {
    if x == 0 { panic!("{}", std::process::id()) }
    if x == 1 { panic!("first") }
    if x == 2 { std::panic::resume_unwind(Box::new(x)) }
    if x == 3 { return 0 }
    x
}
"#;
const FIXED: &str = "#[hax_lib::ensures(|result| result == x)] pub fn classify(x: u8) -> u8 { x }";
const SAVE: &[&str] = &["save", "--from", "report.json"];
const FILE: &[&str] = &["--file", "input.rs", "--function", "classify"];

fn cli(root: &Path, args: &[&[&str]], code: i32) -> Value {
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(root)
        .args(["verificable", "corpus"])
        .args(args.iter().flat_map(|part| part.iter()))
        .args(["--dir", "cases", "--json"])
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(code), "{args:?}: {output:?}");
    let report: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(report["exit_code"], code);
    assert_eq!(report["verified"], false);
    report
}

fn report() -> Value {
    let many = Tester::default()
        .sample_many(BROKEN, "classify", 3)
        .unwrap();
    assert_eq!(many.exit_code(), 7, "{many:?}");
    assert_eq!(many.failures.len(), 2);
    assert_eq!(many.unstable.len(), 1);
    assert_eq!(many.unconfirmed.len(), 1);
    many.json()
}

#[test]
fn save_each_confirmed_case_and_replay_the_fix_and_regression() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let report = report();
    let text = report.to_string();
    fs::write(root.join("report.json"), &text).unwrap();
    let save = |number: &str| cli(root, &[SAVE, FILE, &["--failure", number]], 0);
    let second = save("2");
    let first = save("1");
    let default = cli(root, &[SAVE, FILE], 0);
    assert_eq!(default["id"], first["id"]);
    assert_eq!(default["status"], "duplicate");
    assert_ne!(first["id"], second["id"]);
    for (index, saved) in [&first, &second].iter().enumerate() {
        assert_eq!(saved["status"], "saved");
        let id = saved["id"].as_str().unwrap();
        let entry = fs::read(root.join(format!("cases/{id}.json"))).unwrap();
        let stored: Value = serde_json::from_slice(&entry).unwrap();
        let failure = &report["targets"][0]["failures"][index];
        assert_eq!(stored["case"]["replay"], failure["replay"]);
        let again = save(&(index + 1).to_string());
        assert_eq!(again["status"], "duplicate");
        assert_eq!(again["id"], id);
    }
    assert_eq!(fs::read_to_string(root.join("report.json")).unwrap(), text);
    let source = root.join("input.rs");
    let run = |code, expected: [&str; 2]| {
        let result = cli(root, &[&["run"], FILE], code);
        let cases = result["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 2);
        for (saved, outcome) in [&first, &second].iter().zip(expected) {
            assert!(
                cases.contains(&json!({"id": saved["id"], "outcome": outcome})),
                "{result}"
            );
        }
    };
    fs::write(&source, BROKEN).unwrap();
    cli(root, &[&["run"], FILE, &["--failure", "1"]], 2);
    run(7, ["same_failure", "same_failure"]);
    fs::write(&source, FIXED).unwrap();
    run(6, ["passed", "passed"]);
    fs::write(
        &source,
        FIXED.replace("{ x }", "{ if x == 3 { 0 } else { x } }"),
    )
    .unwrap();
    run(7, ["passed", "same_failure"]);
}

#[test]
fn a_panic_in_the_guard_is_confirmed_without_an_admitted_input() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let source = "#[hax_lib::requires(16 / x > 0)] pub fn classify(x: u8) {}";
    let many = Tester::default()
        .sample_many(source, "classify", 1)
        .unwrap();
    assert_eq!(many.targets[0].methods[0].inputs, 0);
    assert_eq!(
        many.failures[0].kind,
        verificable::testing::Kind::RequiresPanicked
    );
    fs::write(root.join("report.json"), many.json().to_string()).unwrap();
    cli(root, &[SAVE, FILE, &["--failure", "1"]], 0);
    fs::write(root.join("input.rs"), source).unwrap();
    assert_eq!(
        cli(root, &[&["run"], FILE], 7)["cases"][0]["outcome"],
        "same_failure"
    );
}

#[cfg(any(unix, windows))]
fn recorded(home: &Path, source: &str, cases: &str) -> Value {
    let project = home.join("project");
    fs::create_dir_all(&project).unwrap();
    fs::write(project.join("input.rs"), source).unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(&project)
        .args([
            "verificable",
            "test",
            "--json",
            "--pbt",
            "--function",
            "classify",
        ])
        .args(["--max-failures", "3", "--cases", cases, "--examples"])
        .arg(home.join("history"))
        .arg("input.rs")
        .output()
        .unwrap();
    assert_eq!(output.status.code(), Some(7), "{output:?}");
    serde_json::from_slice::<Value>(&output.stdout).unwrap()
}

#[test]
#[cfg(any(unix, windows))]
fn a_saved_guard_panic_is_importable_even_when_no_new_draw_panics() {
    let home = verificable::Workspace::create(None).unwrap();
    let project = home.dir().join("project");
    let source = "#[hax_lib::requires(1 / (x ^ 13) <= 1)] pub fn classify(x: i32) {}";
    let original = recorded(home.dir(), source, "256");
    assert_eq!(original["examples"]["saved"], 1);
    let report = recorded(home.dir(), source, "1");
    assert_eq!(report["failure_from_example"], true);
    let target = &report["targets"][0];
    let method = &target["methods"][0];
    assert_eq!(target["failure"]["kind"], "requires_panicked");
    assert_eq!(target["failure"]["input"]["x"], "13");
    assert_eq!(method["inputs"], method["attempts"]);
    let save = |value: &Value, exit| {
        fs::write(project.join("report.json"), value.to_string()).unwrap();
        cli(&project, &[SAVE, FILE, &["--failure", "1"]], exit)
    };
    save(&report, 0);
    assert_eq!(
        cli(&project, &[&["run"], FILE], 7)["cases"][0]["outcome"],
        "same_failure"
    );
    assert_eq!(
        target["example_replays"],
        json!([target["failure"]["replay"]])
    );
    for (path, value) in [
        ("/failure_from_example", json!(false)),
        ("/targets/0/example_replays", json!([])),
        ("/targets/0/example_replays", json!(["v1-00"])),
        ("/targets/0/example_replays", json!(["v1-1a", "v1-1a"])),
        ("/examples/replayed", json!(0)),
        ("/examples/unreproduced", json!(1)),
    ] {
        let mut edit = report.clone();
        *edit.pointer_mut(path).unwrap() = value;
        save(&edit, 2);
    }
}

#[test]
#[cfg(any(unix, windows))]
fn one_draw_and_two_recordings_give_three_importable_panic_sites() {
    let home = verificable::Workspace::create(None).unwrap();
    let project = home.dir().join("project");
    let first = r#"pub fn classify(x: u8) {
        if x == 200 {panic!("a")}
        if x == 201 {panic!("b")}
    }"#;
    assert_eq!(recorded(home.dir(), first, "1")["examples"]["saved"], 2);
    // The new input domain is sampled, so only the stored examples
    // exercise the two old sites. A new panic is found in one draw.
    let changed = r#"pub fn classify(x: u32) {
        if x == 210-10 {panic!("a")}
        if x == 211-10 {panic!("b")}
        panic!("new")
    }"#;
    let report = recorded(home.dir(), changed, "1");
    let target = &report["targets"][0];
    assert!(report.get("failure_from_example").is_none());
    assert_eq!(target["methods"][0]["inputs"], 1);
    assert_eq!(target["failures"].as_array().unwrap().len(), 3);
    assert!(
        target["failure"]["message"]
            .as_str()
            .unwrap()
            .starts_with("new (line ")
    );
    assert_eq!(target["example_replays"].as_array().unwrap().len(), 2);
    fs::write(project.join("report.json"), report.to_string()).unwrap();
    for number in ["1", "2", "3"] {
        cli(&project, &[SAVE, FILE, &["--failure", number]], 0);
    }
    let checked = cli(&project, &[&["run"], FILE], 7);
    let cases = checked["cases"].as_array().unwrap();
    assert_eq!(cases.len(), 3);
    assert!(cases.iter().all(|case| case["outcome"] == "same_failure"));
}

#[test]
fn the_last_choice_keeps_the_concrete_call_and_edition() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let name = "classify::<u8>";
    let branches: String = (0..16)
        .map(|x| format!("if x == {x} {{ panic!() }} "))
        .collect();
    let source = format!("pub fn classify<T>(x: u8) {{ {branches} }}");
    let tester = Tester {
        edition: verificable::testing::Edition::Rust2021,
        ..Tester::default()
    };
    let many = tester.sample_many(&source, name, 16).unwrap();
    assert_eq!(many.failures.len(), 16, "{many:?}");
    let path = root.join("report.json");
    let file = [
        "--file",
        "input.rs",
        "--function",
        name,
        "--edition",
        "2021",
    ];
    let last = ["--failure", "16"];
    let mut edited = many.json();
    edited["targets"][0]["failures"][15]["replay"] = json!("v1-0f");
    fs::write(&path, edited.to_string()).unwrap();
    cli(root, &[SAVE, &file, &last], 2);
    fs::write(&path, many.json().to_string()).unwrap();
    cli(root, &[SAVE, &file[..4], &last], 2);
    assert!(!root.join("cases").exists());
    let saved = cli(root, &[SAVE, &file, &last], 0);
    let id = saved["id"].as_str().unwrap();
    let entry = fs::read(root.join(format!("cases/{id}.json"))).unwrap();
    let stored: Value = serde_json::from_slice(&entry).unwrap();
    assert_eq!(stored["case"]["replay"], many.failures[15].replay);
    fs::write(root.join("input.rs"), source).unwrap();
    assert_eq!(
        cli(root, &[&["run"], &file], 7)["cases"][0]["outcome"],
        "same_failure"
    );
}

#[test]
fn an_explicit_choice_is_only_for_one_function_sampled_for_multiple_failures() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("report.json");
    fs::write(&file, report().to_string()).unwrap();
    for number in ["0", "3", "17", "-1", "+1", "1.0", "18446744073709551616"] {
        cli(root, &[SAVE, FILE, &["--failure", number]], 2);
    }
    cli(root, &[SAVE, FILE, &["--failure"]], 2);
    cli(
        root,
        &[SAVE, FILE, &["--failure", "1", "--failure", "2"]],
        2,
    );
    let first = ["--failure", "1"];
    cli(
        root,
        &[SAVE, &["--package", "p", "--scenario", "classify"], &first],
        2,
    );
    let mut single = Tester::default()
        .sample("fn classify(x: u8) { panic!() }", "classify")
        .unwrap()
        .json();
    single["path"] = json!("input.rs");
    let project = json!({
        "scope": "project", "files": [single], "exit_code": 7, "status": "failed",
        "verified": false, "error": null
    });
    for value in [&single, &project] {
        fs::write(&file, value.to_string()).unwrap();
        cli(root, &[SAVE, FILE, &first], 2);
    }
    assert!(!root.join("cases").exists());
    assert_eq!(cli(root, &[SAVE, FILE], 0)["status"], "saved");
    fs::write(&file, single.to_string()).unwrap();
    assert_eq!(cli(root, &[SAVE, FILE], 0)["status"], "duplicate");
}

#[test]
fn inconsistent_or_incomplete_evidence_writes_nothing() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path();
    let file = root.join("report.json");
    let report = report();
    let target = &report["targets"][0];
    let reject = |text: String| {
        fs::write(&file, text).unwrap();
        cli(root, &[SAVE, FILE, &["--failure", "2"]], 2);
        cli(root, &[SAVE, FILE], 2);
        assert!(!root.join("cases").exists());
    };
    for (path, value) in [
        ("/status", json!("timeout")),
        ("/error", json!({})),
        ("/verified", json!(true)),
        ("/file_verified", json!(true)),
        ("/scope", json!("file")),
        ("/seed", Value::Null),
        ("/max_failures", json!(1)),
        ("/max_failures", json!(17)),
        ("/max_failures", json!("3")),
        ("/targets", json!([target, target])),
        ("/targets", json!([target, {"name": "another"}])),
        ("/targets/0/name", json!("another")),
        ("/targets/0/status", json!("incomplete")),
        ("/targets/0/classes", json!(["async"])),
        ("/targets/0/classes", json!(["unsafe"])),
        ("/targets/0/missing", json!(["pbt"])),
        ("/targets/0/methods/0/status", json!("missing")),
        ("/targets/0/methods/0/inputs", json!(0)),
        ("/targets/0/methods/0/unchecked", json!(1)),
        ("/targets/0/methods/0/attempts", json!(u64::MAX)),
        ("/targets/0/methods/0/filtered", json!(u64::MAX)),
        ("/targets/0/failure", target["failures"][1].clone()),
        ("/targets/0/failures/1", target["failure"].clone()),
        ("/targets/0/failures/1", target["unstable"][0].clone()),
        ("/targets/0/failures/1", target["unconfirmed"][0].clone()),
        ("/targets/0/failures/1/reproduced", json!(false)),
        ("/targets/0/failures/1/shrunk", Value::Null),
        ("/targets/0/failures/1/order", json!([1])),
        ("/targets/0/failures/1/kind", json!("timed_out")),
        ("/targets/0/failures/1/kind", json!("invariant_violated")),
        ("/targets/0/failures/1/method", json!("miri")),
        ("/targets/0/failures/1/input", json!({"x": 3})),
        ("/targets/0/failures/1/message", Value::Null),
        ("/targets/0/failures/1/result", json!(false)),
        ("/targets/0/failures/1/replay", json!("v1-8300")),
        (
            "/targets/0/failures/1/replay",
            target["unstable"][0]["replay"].clone(),
        ),
        ("/targets/0/unconfirmed/0/reproduced", json!(true)),
    ] {
        eprintln!("Checking {path}");
        let mut edited = report.clone();
        *edited.pointer_mut(path).unwrap() = value;
        reject(edited.to_string());
    }
    for key in ["failure", "failures", "unstable", "unconfirmed"] {
        let mut edited = report.clone();
        edited["targets"][0].as_object_mut().unwrap().remove(key);
        reject(edited.to_string());
    }
    for (key, value) in [
        ("reproduced", json!(false)),
        ("replay", json!("v1-8100")),
        ("replay_available", json!(false)),
        ("input_truncated", json!(true)),
        ("result", json!("42")),
    ] {
        let mut edited = report.clone();
        let item = &mut edited["targets"][0];
        item["failures"][0][key] = value;
        item["failure"] = item["failures"][0].clone();
        reject(edited.to_string());
    }
    let mut nested = report.clone();
    nested["path"] = json!("input.rs");
    reject(
        json!({
            "scope": "project", "files": [nested], "exit_code": 7, "status": "failed",
            "verified": false, "error": null
        })
        .to_string(),
    );
    let mut edited = report.clone();
    edited.as_object_mut().unwrap().remove("max_failures");
    reject(edited.to_string());
    reject(report.to_string().replacen(
        r#""max_failures":"#,
        r#""max_failures":1,"max_failures":"#,
        1,
    ));
    assert!(!root.join("cases").exists());
}
