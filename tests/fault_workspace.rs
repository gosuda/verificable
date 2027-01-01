//! Campaigns run in an ordinary locked workspace with no Verificable dependency.
use serde_json::{Value, json};
use std::{
    fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};
use tempfile::TempDir;

struct Project {
    parent: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(first: &str, second: &str) -> Self {
        let parent = tempfile::tempdir().unwrap();
        let root = parent.path().join("workspace");
        for (dir, name, source) in [
            ("one", "alpha", first),
            ("two", "beta", second),
            ("excluded", "outside", "this is not Rust"),
        ] {
            let dir = root.join("crates").join(dir);
            fs::create_dir_all(dir.join("src")).unwrap();
            fs::write(
                dir.join("Cargo.toml"),
                format!("[package]\nname='{name}'\nversion='0.1.0'\nedition='2021'\n"),
            )
            .unwrap();
            fs::write(dir.join("src/lib.rs"), source).unwrap();
        }
        fs::write(root.join("Cargo.toml"), "[workspace]\nresolver='2'\nmembers=['crates/*']\nexclude=['crates/excluded']\ndefault-members=['crates/two']\n").unwrap();
        fs::write(root.join("Cargo.lock"), "version=4\n[[package]]\nname='alpha'\nversion='0.1.0'\n[[package]]\nname='beta'\nversion='0.1.0'\n").unwrap();
        Self { parent, root }
    }

    fn cache(&self) -> PathBuf {
        self.parent.path().join("results")
    }

    fn exec(&self, args: &[&str], code: i32) -> Output {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(&self.root)
            .env("CARGO_HOME", self.parent.path().join("cargo"))
            .env("VERIFICABLE_INCREMENTAL", "on")
            .env("VERIFICABLE_INCREMENTAL_DIR", self.cache())
            .args(["verificable", "fault"])
            .args(if args.contains(&"--timeout") {
                &[][..]
            } else {
                &["--timeout", "600"]
            })
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
        assert!(!self.root.join("target").exists());
        output
    }

    fn json(&self, args: &[&str], code: i32) -> Value {
        let output = self.exec(&[args, &["--json"]].concat(), code);
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(report["exit_code"], code);
        let s = &report["summary"];
        let count = |key: &str| report[key].as_array().unwrap().len();
        assert_eq!(s["found"], count("sites"));
        assert_eq!(s["eligible"], s["discovered"]);
        assert_eq!(s["attempted"], count("attempts"));
        assert_eq!(s["remaining"], count("remaining"));
        assert_eq!(s["unobserved"], count("unobserved"));
        let interrupted = report["attempts"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|a| a["status"] == "interrupted")
            .count();
        assert_eq!(s["interrupted"], interrupted);
        assert_eq!(
            s["planned"],
            count("attempts") - interrupted + count("remaining")
        );
        assert_eq!(
            report["timing"]["attempt_ms"].as_array().unwrap().len(),
            count("attempts")
        );
        assert_eq!(
            s["injected"],
            s["passed"].as_u64().unwrap() + s["failed"].as_u64().unwrap()
        );
        assert_eq!(
            s["held"],
            s["skipped_by_reason"]
                .as_object()
                .unwrap()
                .values()
                .map(|v| v.as_u64().unwrap())
                .sum::<u64>()
        );
        report
    }

    fn save(&self, report: &Value) {
        fs::write(self.parent.path().join("prior.json"), report.to_string()).unwrap();
    }
}

const A: &str = r#"
pub fn load() -> Result<(), String> { Ok(()) }
fn held() -> Result<u32, String> { Ok(1) }
fn other() -> Result<u32, String> { Ok(2) }
#[test] fn alpha() { let _ = load(); }
"#;

#[test]
fn package_names_select_definitions_and_tests_including_non_default_members() {
    let p = Project::new(
        A,
        &A.replace("alpha()", "beta()")
            .replace("let _ = load();", "load().unwrap();"),
    );
    let listed = p.json(&["--list", "--workspace"], 0);
    assert_eq!(listed["summary"]["found"], 6);
    assert_eq!(listed["summary"]["eligible"], 2);
    assert_eq!(listed["summary"]["held"], 4);
    let held = listed["sites"][1]["reason"].as_str().unwrap();
    assert_eq!(listed["summary"]["skipped_by_reason"][held], 4);
    let alpha = p.json(&["--run", "--package", "alpha"], 6);
    assert_eq!(alpha["original_tests"], 1);
    assert_eq!(alpha["summary"]["eligible"], 1);
    assert_eq!(alpha["summary"]["reached"], 1);
    assert_eq!(alpha["summary"]["tested"], 1);
    assert_eq!(alpha["summary"]["passed"], 2);
    assert!(
        alpha["sites"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["file"] == "crates/one/src/lib.rs")
    );
    let text = String::from_utf8(p.exec(&["--package", "alpha"], 0).stdout).unwrap();
    for expected in [
        "found=3",
        "eligible=1",
        "reached=0",
        "tested=0",
        &format!("skipped=2 {held}"),
    ] {
        assert!(text.contains(expected), "{text}");
    }
    for args in [
        &["--list", "--package", "one"][..],
        &["--package", "outside"],
        &["--package", "a*"],
        &["--workspace", "--package", "alpha"],
        &["--package", "alpha", "--file", "crates/two/src/lib.rs"],
        &["--list", "--resume", "../prior.json"],
    ] {
        p.json(args, 2);
    }
}

#[test]
fn workspace_continues_every_success_and_matches_an_uninterrupted_campaign() {
    let p = Project::new(
        r#"
pub fn first(ok: bool) -> Result<(), String> { if ok { Ok(()) } else { Err("natural".into()) } }
pub fn second() -> Result<(), String> { Ok(()) }
pub fn third() -> Result<(), String> { Ok(()) }
#[test] fn one() {
    let _ = first(false);
    let _ = first(true);
    let _ = first(true);
    let _ = second();
    let _ = third();
}
"#,
        r#"
pub fn fourth() -> Result<(), String> { Ok(()) }
pub fn fifth() -> Result<(), String> { Ok(()) }
pub fn sixth() -> Result<(), String> { Ok(()) }
pub fn unused() -> Result<(), String> { Ok(()) }
#[test] fn two() {
    let _ = fourth();
    let _ = fifth();
    let _ = sixth();
}
"#,
    );
    let first = p.json(
        &["--run", "--workspace", "--limit", "1", "--action", "fail"],
        8,
    );
    assert_eq!(first["summary"]["eligible"], 7);
    assert_eq!(first["summary"]["selected"], 1);
    assert_eq!(first["attempts"][0]["nth"], 2);
    assert_eq!(first["remaining"][0]["nth"], 3);
    assert_eq!(first["summary"]["unobserved"], 6);
    assert_eq!(first["incremental"]["stored"], 0);
    p.save(&first);
    let next = p.json(
        &[
            "--run",
            "--resume",
            "../prior.json",
            "--limit",
            "2",
            "--action",
            "fail",
        ],
        8,
    );
    assert_eq!(next["summary"]["attempted"], 3);
    assert_eq!(next["resume"]["restored_attempts"], 1);
    assert_eq!(next["attempts"][1]["nth"], 3);
    p.save(&next);
    let rest = p.json(
        &["--run", "--resume", "../prior.json", "--action", "fail"],
        8,
    );
    assert_eq!(rest["resume"]["restored_attempts"], 3);
    assert_eq!(rest["summary"]["reached"], 6);
    assert_eq!(rest["summary"]["tested"], 6);
    assert_eq!(rest["summary"]["attempted"], 7);
    assert_eq!(rest["summary"]["not_reached"], 1);
    assert_eq!(rest["summary"]["incomplete"], 1);
    assert_eq!(rest["unobserved"], json!([]));
    assert_eq!(rest["remaining"], json!([]));
    let full = p.json(&["--run", "--workspace", "--action", "fail"], 8);
    for field in [
        "sites",
        "observations",
        "attempts",
        "summary",
        "original_tests",
    ] {
        assert_eq!(rest[field], full[field], "{field}");
    }
    let sample = p.json(&["--run", "--action", "fail"], 8);
    assert_eq!(sample["summary"]["selected"], 5);
    assert_eq!(sample["summary"]["attempted"], 5);
}

const RESUME: &[&str] = &["--run", "--resume", "../prior.json"];

fn change_and_reject(p: &Project, path: &Path, bytes: &str) {
    let saved = fs::read(path).unwrap();
    fs::write(path, bytes).unwrap();
    p.json(RESUME, 2);
    fs::write(path, saved).unwrap();
}

#[test]
fn resume_refuses_changed_inputs_and_never_trusts_passes_from_a_report() {
    let p = Project::new(&A.replace("let _ = load();", "load().unwrap();"), "");
    let limited = p.json(&["--run", "--workspace", "--limit", "1"], 7);
    assert_eq!(limited["summary"]["failed"], 1);
    p.save(&limited);
    for (path, text) in [
        ("crates/one/src/lib.rs", "this is a syntax error"),
        ("Cargo.toml", "[malformed"),
        (
            "crates/two/src/lib.rs",
            "// changed but no eligible functions",
        ),
        ("Cargo.lock", "# changed lock"),
    ] {
        change_and_reject(&p, &p.root.join(path), text);
    }
    let clone = Project::new(&A.replace("let _ = load();", "load().unwrap();"), "");
    clone.save(&limited);
    clone.json(RESUME, 2);
    p.json(&[RESUME, &["--package", "alpha"]].concat(), 2);
    p.json(&[RESUME, &["--action", "lose-response"]].concat(), 2);
    let mut forged = limited.clone();
    forged["attempts"][0]["status"] = json!("passed");
    forged["attempts"][0]
        .as_object_mut()
        .unwrap()
        .remove("failed_tests");
    forged["summary"]["passed"] = json!(1);
    forged["summary"]["failed"] = json!(0);
    forged["exit_code"] = json!(8);
    forged["status"] = json!("incomplete");
    p.save(&forged);
    p.json(RESUME, 2);
    // Removing the marker cannot turn the forged row into a success either.
    forged["resume"]["checkpointed"] = json!(false);
    p.save(&forged);
    let checked = p.json(RESUME, 7);
    assert_eq!(checked["resume"]["restored_attempts"], 0);
    assert_eq!(checked["summary"]["failed"], 2);
    p.save(&limited);
    let resumed = p.json(RESUME, 7);
    assert_eq!(resumed["summary"]["failed"], 2);
    assert_eq!(resumed["summary"]["incomplete"], 0);
    assert_eq!(resumed["attempts"][0], limited["attempts"][0]);
    fs::remove_dir_all(p.cache()).unwrap();
    p.json(RESUME, 2);
}

#[test]
fn same_test_count_but_different_ignored_names_invalidates_a_checkpoint() {
    let p = Project::new(
        &format!(
            "{A}
#[cfg(changed)] #[test] #[ignore] fn ignored_after() {{}}
#[cfg(not(changed))] #[test] #[ignore] fn ignored_before() {{}}
"
        ),
        "",
    );
    let flag = p.parent.path().join("changed");
    fs::write(
        p.root.join("crates/one/build.rs"),
        format!(
            r#"fn main() {{
    println!("cargo:rustc-check-cfg=cfg(changed)");
    if std::path::Path::new({flag:?}).exists() {{
        println!("cargo:rustc-cfg=changed");
    }}
}}"#
        ),
    )
    .unwrap();
    let limited = p.json(&["--run", "--workspace", "--limit", "1"], 8);
    assert_eq!(limited["original_tests"], 1);
    assert_eq!(limited["resume"]["checkpointed"], true);
    p.save(&limited);
    fs::write(flag, "").unwrap();
    let rejected = p.json(RESUME, 2);
    assert_eq!(rejected["original_tests"], 1);
    assert_eq!(rejected["summary"]["attempted"], 0);
    assert!(rejected["notes"][0].as_str().unwrap().contains("inventory"));
}

#[test]
fn changed_call_lengths_are_checked_even_when_the_pending_prefix_is_unchanged() {
    let p = Project::new("", "");
    let flag = p.parent.path().join("length");
    fs::write(
        p.root.join("crates/one/src/lib.rs"),
        format!(
            r#"pub fn write(buf: &[u8]) -> std::io::Result<usize> {{ Ok(buf.len()) }}
#[test] fn writer() {{
    let length = if std::path::Path::new({flag:?}).exists() {{ 5 }} else {{ 4 }};
    let _ = write(&[0;5][..length]);
}}"#
        ),
    )
    .unwrap();
    let limited = p.json(&["--run", "--workspace", "--limit", "2"], 8);
    assert_eq!(limited["remaining"][0]["action"], "partial-write");
    assert_eq!(limited["remaining"][0]["prefix_bytes"], 2);
    p.save(&limited);
    fs::write(&flag, "").unwrap();
    let rejected = p.json(RESUME, 2);
    assert!(
        rejected["notes"][0]
            .as_str()
            .unwrap()
            .contains("calls changed")
    );
    assert_eq!(rejected["summary"]["passed"], 0);
    fs::remove_file(flag).unwrap();
    let resumed = p.json(RESUME, 6);
    assert_eq!(resumed["summary"]["passed"], 3);
    assert_eq!(resumed["summary"]["tested"], 1);
    assert_eq!(resumed["attempts"][2]["prefix_bytes"], 2);
}

#[test]
fn a_timeout_keeps_a_confirmed_failure_and_retries_only_the_interrupted_plan() {
    let p = Project::new("", "");
    let flag = p.parent.path().join("wait");
    let baseline = p.parent.path().join("baseline");
    let log = p.parent.path().join("injections");
    fs::write(&flag, "").unwrap();
    fs::write(
        p.root.join("crates/one/src/lib.rs"),
        format!(
            r#"pub fn store(paid: &mut u8) -> Result<(), String> {{
    *paid += 1;
    Ok(())
}}
#[test] fn client() {{
    use std::io::Write;
    if std::path::Path::new({baseline:?}).exists() {{
        std::thread::sleep(std::time::Duration::from_secs(60));
    }}
    let mut paid = 0;
    if store(&mut paid).is_err() {{
        let mut log = std::fs::OpenOptions::new().create(true).append(true).open({log:?}).unwrap();
        log.write_all(&[paid]).unwrap();
        if paid == 1 && std::path::Path::new({flag:?}).exists() {{
            std::thread::sleep(std::time::Duration::from_secs(60));
        }}
        assert_eq!(paid, 1);
    }}
}}"#
        ),
    )
    .unwrap();
    let stop = p.json(
        &["--run", "--package", "alpha", "--lib", "--timeout", "25"],
        7,
    );
    assert_eq!(stop["status"], "failed");
    assert_eq!(stop["timed_out"], true);
    assert_eq!(stop["summary"]["incomplete"], 1);
    assert_eq!(stop["summary"]["failed"], 1);
    assert_eq!(stop["attempts"][1]["status"], "interrupted");
    assert_eq!(stop["remaining"][0]["action"], "lose-response");
    assert_eq!(stop["incremental"]["stored"], 0);
    assert_eq!(fs::read(&log).unwrap(), [0, 0, 1]);
    p.save(&stop);
    fs::write(&baseline, "").unwrap();
    let again = p.json(
        &[RESUME, &["--package", "alpha", "--lib", "--timeout", "5"]].concat(),
        7,
    );
    assert_eq!(again["timed_out"], true);
    assert_eq!(again["summary"]["failed"], 1);
    assert_eq!(again["summary"]["interrupted"], 0);
    assert_eq!(again["remaining"], stop["remaining"]);
    p.save(&again);
    fs::remove_file(baseline).unwrap();
    fs::remove_file(flag).unwrap();
    let resumed = p.json(&[RESUME, &["--package", "alpha", "--lib"]].concat(), 7);
    assert_eq!(resumed["summary"]["attempted"], 2);
    assert_eq!(resumed["summary"]["injected"], 2);
    assert_eq!(resumed["summary"]["failed"], 1);
    assert_eq!(resumed["summary"]["incomplete"], 0);
    assert_eq!(resumed["timed_out"], false);
    assert_eq!(resumed["attempts"][1]["status"], "passed");
    assert_eq!(resumed["timing"]["attempt_ms"][0], Value::Null);
    assert!(resumed["timing"]["attempt_ms"][1].is_u64());
    assert_eq!(fs::read(log).unwrap(), [0, 0, 1, 1, 1]);
}
