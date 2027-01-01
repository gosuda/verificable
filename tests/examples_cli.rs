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
