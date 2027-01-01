//! Exercise local history and explicit opt-in across independent CLI calls.
#![cfg(any(unix, windows))]

use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use verificable::Workspace;

struct Fixture {
    home: Workspace,
    source: PathBuf,
}

impl Fixture {
    fn new(source: &str) -> Self {
        let home = Workspace::create(None).unwrap();
        let project = home.dir().join("project");
        fs::create_dir(&project).unwrap();
        let file = project.join("sample.rs");
        fs::write(&file, source).unwrap();
        Self { home, source: file }
    }

    fn run(&self, args: &[&str], ci: bool, code: i32) -> Value {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        cmd.current_dir(self.source.parent().unwrap())
            .env_remove("CI")
            .env_remove("VERIFICABLE_CHECK_ACTIVE")
            .env_remove("VERIFICABLE_INCREMENTAL")
            .env(
                "VERIFICABLE_INCREMENTAL_DIR",
                self.home.dir().join("results"),
            )
            .env("XDG_CACHE_HOME", self.home.dir().join("cache"));
        if ci {
            cmd.env("CI", "1");
        }
        let out = cmd
            .args(["verificable", "test", "--json"])
            .args(args)
            .arg("sample.rs")
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(code), "{args:?}: {out:?}");
        let value: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(value["exit_code"], code);
        assert_eq!(value["verified"], false);
        value
    }

    fn sample(&self, flags: &[&str], code: i32) -> Value {
        let dir = self.home.dir().join("history");
        let args = [
            "--pbt",
            "--function",
            "f",
            "--examples",
            dir.to_str().unwrap(),
        ];
        self.run(&[args.as_slice(), flags].concat(), true, code)
    }

    fn two_panics() -> Self {
        let p = Self::new(r#"fn f(x:bool){if x{panic!("b")} panic!("a")}"#);
        let first = p.sample(&["--max-failures", "2"], 7);
        assert_eq!(first["examples"]["saved"], 2);
        assert_eq!(first["targets"][0]["failures"][1]["input"]["x"], "true");
        p
    }
}

#[test]
fn replaying_a_locationless_unwind_cannot_confirm_it() {
    let p = Fixture::two_panics();
    fs::write(
        &p.source,
        "fn f(x:bool){if x{std::panic::resume_unwind(Box::new(x))}}",
    )
    .unwrap();
    for flags in [
        &["--max-failures", "2"][..],
        &["--classify", "yes=x", "--target", "1"],
    ] {
        let fresh = p.run(
            &[&["--pbt", "--function", "f", "--no-examples"][..], flags].concat(),
            true,
            8,
        );
        let replayed = p.sample(flags, 8);
        assert_eq!(replayed["targets"], fresh["targets"]);
        assert_eq!(replayed["examples"]["replayed"], 2);
        assert_eq!(replayed["examples"]["unreproduced"], 1);
        assert_eq!(replayed["examples"]["saved"], 0);
        assert!(replayed.get("failure_from_example").is_none());
        let target = &replayed["targets"][0];
        assert!(target["failure"].is_null());
        assert!(target["failures"].as_array().unwrap().is_empty());
        assert!(target["unstable"].as_array().unwrap().is_empty());
        let [only] = target["unconfirmed"].as_array().unwrap().as_slice() else {
            panic!("expected one observation: {target}");
        };
        assert_eq!(only["input"]["x"], "true");
        assert_eq!(only["reproduced"], false);
        assert_eq!(only["shrunk"], false);
    }
}

#[test]
fn an_interrupted_history_keeps_its_confirmed_primary_and_no_sample_counts() {
    let p = Fixture::two_panics();
    fs::write(
        &p.source,
        r#"fn f(x:bool){if x{panic!("b")} std::process::exit(0)}"#,
    )
    .unwrap();
    let report = p.sample(&["--max-failures", "2"], 3);
    assert_eq!(report["error"]["kind"], "evidence");
    assert_eq!(report["failure_from_example"], true);
    assert_eq!(report["examples"]["same_failure"], 1);
    assert_eq!(report["examples"]["replayed"], 1);
    assert_eq!(report["examples"]["saved"], 0);
    let target = &report["targets"][0];
    assert_eq!(target["status"], "incomplete");
    assert_eq!(target["methods"][0]["attempts"], 0);
    assert_eq!(target["methods"][0]["inputs"], 0);
    assert_eq!(target["failures"].as_array().unwrap().len(), 1);
    assert_eq!(target["failure"], target["failures"][0]);
    assert_eq!(target["failure"]["input"]["x"], "true");
    assert_eq!(target["failure"]["reproduced"], true);
    assert!(target["unstable"].as_array().unwrap().is_empty());
    assert!(target["unconfirmed"].as_array().unwrap().is_empty());
}

#[test]
fn an_interrupted_recheck_does_not_erase_identical_evidence() {
    let p = Fixture::two_panics();
    // The file exists only while the generator waits for the supervisor.
    // Interrupt the fresh check after both historical runs have finished.
    fs::write(
        &p.source,
        r#"fn f(x: bool) {
        if x {
            if std::path::Path::new("../pending").exists() { std::process::exit(0) }
            panic!("b")
        }
    }"#,
    )
    .unwrap();
    let report = p.sample(&["--max-failures", "2"], 3);
    let target = &report["targets"][0];
    assert_eq!(report["examples"]["replayed"], 2);
    assert_eq!(report["examples"]["unreproduced"], 0);
    assert_eq!(target["methods"][0]["inputs"], 2);
    assert_eq!(report["failure_from_example"], true);
    assert_eq!(target["failures"].as_array().unwrap().len(), 1);
    assert_eq!(target["failure"], target["failures"][0]);
    assert_eq!(target["failure"]["input"]["x"], "true");
    assert_eq!(target["failure"]["reproduced"], true);
    assert_eq!(target["failure"]["shrunk"], false);
    assert!(target["unconfirmed"].as_array().unwrap().is_empty());
    assert!(target["unstable"].as_array().unwrap().is_empty());
}

#[test]
fn a_recording_cannot_override_a_panic_that_moved_during_fresh_confirmation() {
    let p = Fixture::two_panics();
    fs::write(
        &p.source,
        r#"fn f(x: bool) {
        if !x { return }
        if std::env::args().any(|arg| arg == "confirm") { panic!("same") } else { panic!("same") }
    }"#,
    )
    .unwrap();
    let report = p.sample(&["--max-failures", "2"], 8);
    let target = &report["targets"][0];
    assert!(target["failure"].is_null());
    assert!(target["failures"].as_array().unwrap().is_empty());
    assert!(target["unconfirmed"].as_array().unwrap().is_empty());
    assert_eq!(target["unstable"].as_array().unwrap().len(), 1);
    assert_eq!(target["unstable"][0]["input"]["x"], "true");
    assert_eq!(target["unstable"][0]["reproduced"], false);
}

#[test]
#[cfg(unix)]
fn history_catches_an_input_missed_by_both_cached_and_new_draws() {
    // The other function provides the only hint that generates 200.
    let p = Fixture::new(
        r"fn spare(x:i32)->i32{x.min(200)}
#[hax_lib::requires(x>=100)] #[hax_lib::ensures(|r| r!=210-10)] fn signed(x:i32)->i32{x}",
    );
    let alone = &["--function", "signed", "--cases", "6"][..];
    let cold = p.run(alone, false, 6);
    assert_eq!(cold["incremental"]["executed"], 1);
    assert_eq!(p.run(alone, false, 6)["incremental"]["reused"], 1);
    let first = p.run(&["--cases", "6"], false, 7);
    assert_eq!(first["examples"]["saved"], 1);
    let witness = &first["targets"][1]["failure"];
    assert_eq!(witness["input"]["x"], "200");

    for opts in [alone.to_vec(), [&["--fresh"][..], alone].concat()] {
        let again = p.run(&opts, false, 7);
        assert_eq!(again["examples"]["same_failure"], 1);
        assert_eq!(again["targets"][0]["methods"][0]["attempts"], 0);
        assert_eq!(again["targets"][0]["failure"]["replay"], witness["replay"]);
        assert_eq!(again["incremental"]["reused"], 0);
    }

    let flags = ["--pbt", "--max-failures", "2", "--classify", "hi=x>=100"];
    let new = p.run(&[flags.as_slice(), alone].concat(), false, 7);
    assert_eq!(new["failure_from_example"], true);
    assert_eq!(new["examples"]["same_failure"], 1);
    let target = &new["targets"][0];
    assert_eq!(target["failures"][0], target["failure"]);
    assert_eq!(target["failure"]["replay"], witness["replay"]);
    assert_eq!(target["distribution"]["inputs"], 6);
    assert_eq!(target["distribution"]["labels"][0]["count"], 6);
    for flag in ["--no-examples", "--no-cache"] {
        let without = p.run(&[&[flag][..], alone].concat(), false, 6);
        assert!(without.get("examples").is_none());
    }
    assert!(p.run(alone, true, 6).get("examples").is_none());
}

#[test]
fn explicit_directory_keeps_three_failures_outside_the_new_input_budget_in_ci() {
    let p = Fixture::new(include_str!("objectives/inputs.rs"));
    let dir = p.home.dir().join("examples");
    let flags = [
        "--pbt",
        "--function",
        "classify",
        "--examples",
        dir.to_str().unwrap(),
    ];
    let args = [&flags[..], &["--max-failures", "3"]].concat();
    let first = p.run(&args, true, 7);
    assert_eq!(first["examples"]["saved"], 3);
    let again = p.run(&args, true, 7);
    assert_eq!(again["examples"]["same_failure"], 3);
    assert_eq!(again["examples"]["saved"], 0);
    assert_eq!(first["targets"], again["targets"]);
    fs::write(&p.source, "pub fn classify(x:u8)->u8{x}").unwrap();
    let fixed = p.run(&args, true, 6);
    assert_eq!(fixed["examples"]["passed"], 3);
    assert_eq!(fixed["targets"][0]["methods"][0]["inputs"], 256);
    assert_eq!(p.run(&flags, true, 6)["examples"]["passed"], 3);
    assert_eq!(p.run(&flags, true, 6)["incremental"]["reused"], 1);
    let record = fs::read_dir(&dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.extension().is_some_and(|ext| ext == "json"))
        .unwrap();
    fs::write(record, b"{}").unwrap();
    for request in [&flags[..], &args[..]] {
        let invalid = p.run(request, true, 2);
        assert!(invalid["error"].is_object());
        assert_ne!(invalid["incremental"]["reused"], 1);
    }
}

#[test]
fn rejects_an_ambiguous_or_ignored_explicit_database() {
    let p = Fixture::new("pub fn value(x:u8)->u8{x}");
    let dir = p.home.dir().join("history");
    p.run(&["--examples", "relative"], true, 2);
    for flag in ["--no-examples", "--no-cache", "--coverage"] {
        p.run(&["--examples", dir.to_str().unwrap(), flag], true, 2);
    }
    assert!(!dir.exists());
}
