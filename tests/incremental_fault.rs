//! Count actual test executions outside the snapshot, independently of the report.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use tempfile::TempDir;

const WRITE: &str = "pub fn write(b: &[u8]) -> std::io::Result<usize> { Ok(b.len()) }";
const FAIL: &[&str] = &["--run", "--action", "fail"];
const PARTIAL: &[&str] = &["--run", "--action", "partial-write"];

struct Project {
    temp: TempDir,
    root: PathBuf,
}

impl Project {
    fn new(body: &str) -> Self {
        let base = std::path::absolute(std::env::temp_dir()).unwrap();
        let temp = tempfile::tempdir_in(base).unwrap();
        let root = temp.path().join("project");
        for dir in ["src", "tests", "size/src"] {
            fs::create_dir_all(root.join(dir)).unwrap();
        }
        for (file, text) in [
            (
                "Cargo.toml",
                "[package]
name='fixture'
version='0.1.0'
edition='2021'
[dependencies]
size={path='size'}
[workspace]
exclude=['size']
",
            ),
            (
                "size/Cargo.toml",
                "[package]\nname='size'\nversion='0.1.0'\nedition='2021'\n",
            ),
            ("size/src/lib.rs", "pub const N: usize = 5;"),
            (
                "Cargo.lock",
                "version=4
[[package]]
name='fixture'
version='0.1.0'
dependencies=['size']
[[package]]
name='size'
version='0.1.0'
",
            ),
            (
                "src/lib.rs",
                &format!("{WRITE}\nfn held() -> Result<(), String> {{ Ok(()) }}\n"),
            ),
        ] {
            fs::write(root.join(file), text).unwrap();
        }
        let project = Self { temp, root };
        project.test(body);
        project
    }

    fn test(&self, body: &str) {
        let path = self.temp.path().join("runs");
        let test = format!(
            r#"use fixture::write;
#[test]
fn private_test() {{
    use std::io::Write;
    let mut log = std::fs::OpenOptions::new().append(true).open({path:?}).unwrap();
    let turn = log.metadata().unwrap().len();
    log.write_all(b"+").unwrap();
    println!("raw-private");
    {body}
}}
"#
        );
        fs::write(self.root.join("tests/client.rs"), test).unwrap();
    }

    fn run(&self, mode: &str, args: &[&str], code: i32, runs: usize) -> Value {
        self.run_with(mode, args, code, runs, &[])
    }

    fn run_with(
        &self,
        mode: &str,
        args: &[&str],
        code: i32,
        runs: usize,
        env: &[(&str, &std::ffi::OsStr)],
    ) -> Value {
        let log = self.temp.path().join("runs");
        fs::write(&log, "").unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(&self.root)
            .env("VERIFICABLE_TEST_ENV", "STRICT")
            .envs(env.iter().copied())
            .env(
                "VERIFICABLE_INCREMENTAL_DIR",
                self.temp.path().join("cache"),
            )
            .args(["verificable", "fault", "--json"])
            .args(args)
            .args((!mode.is_empty()).then_some(mode))
            .output()
            .unwrap();
        assert_eq!(result.status.code(), Some(code), "{args:?} {result:?}");
        let report: Value = serde_json::from_slice(&result.stdout).unwrap();
        assert_eq!(report["exit_code"], code);
        if code != 124 {
            assert_eq!(fs::read(log).unwrap().len(), runs, "{report}");
        }
        {
            let stats = &report["incremental"];
            assert_eq!(stats["schema"], 1);
            let expected = if mode == "--fresh" {
                "refresh"
            } else {
                "reuse"
            };
            assert_eq!(stats["mode"], expected);
            if code == 6 && env.is_empty() {
                assert_eq!(stats["bypassed"], 0, "{report}");
            }
            if code != 124 {
                let executed = stats["executed"].as_u64().unwrap();
                let bypassed = stats["bypassed"].as_u64().unwrap();
                assert_eq!(executed + bypassed, (runs / 2) as u64, "{report}");
            }
            assert!(
                stats["units"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .all(|unit| unit["method"] == "fault")
            );
            if runs != 0 || code != 6 {
                assert_eq!(stats["reused"], 0, "{report}");
            }
        }
        report
    }

    fn check(&self, args: &[&str], code: i32, runs: usize) -> Value {
        self.run("--incremental", args, code, runs)
    }
}

#[test]
fn cargo_home_override_cannot_hide_a_changed_dependency() {
    let p = Project::new(r#"let result = write(b"input"); if size::N == 7 { result.unwrap(); }"#);
    let home = p.temp.path().join("home");
    let dep = p.temp.path().join("external");
    fs::create_dir(&home).unwrap();
    fs::rename(p.root.join("size"), &dep).unwrap();
    let manifest = p.root.join("Cargo.toml");
    let text = fs::read_to_string(&manifest).unwrap();
    fs::write(manifest, text.replace("{path='size'}", "'=0.1.0'")).unwrap();
    fs::write(
        home.join("config.toml"),
        format!("[patch.crates-io]\nsize={{path={dep:?}}}\n"),
    )
    .unwrap();
    let vars = [("CARGO_HOME", home.as_os_str())];
    let first = p.run_with("", FAIL, 6, 6, &vars);
    assert_eq!(first["incremental"]["bypassed"], 3);
    assert_eq!(first["incremental"]["stored"], 0);
    fs::write(dep.join("src/lib.rs"), "pub const N: usize = 7;").unwrap();
    p.run_with("", FAIL, 7, 6, &vars);
}

#[test]
fn a_home_setting_cannot_override_a_test_input_or_reuse_a_warm_campaign() {
    let p = Project::new(r#"let r = write(b"input"); if env!("STRICT") == "1" { r.unwrap(); }"#);
    let home = p.temp.path().join("home");
    fs::create_dir(&home).unwrap();
    fs::write(home.join("config"), "[build]\njobs=1\n").unwrap();
    let vars = [
        ("CARGO_HOME", home.as_os_str()),
        ("STRICT", std::ffi::OsStr::new("0")),
    ];
    let run = |code, runs| p.run_with("", FAIL, code, runs, &vars);
    assert_eq!(run(6, 6)["incremental"]["stored"], 3);
    assert_eq!(run(6, 0)["incremental"]["reused"], 3);

    // Even a second file masked by the legacy name must be checked.
    let config = home.join("config.toml");
    let settings = "[env]\nSTRICT={value='1',force=true}\n";
    fs::write(&config, settings).unwrap();
    let denied = run(3, 0);
    assert_eq!(denied["incremental"]["stored"], 0);
    assert_eq!(denied["summary"]["injected"], 0);
    assert_eq!(fs::read_to_string(&config).unwrap(), settings);
    fs::remove_file(config).unwrap();
    assert_eq!(run(6, 0)["incremental"]["reused"], 3);
}

#[test]
fn environment_reads_are_inputs_to_the_whole_campaign() {
    for condition in [
        r#"env!("STRICT") == "1""#,
        r#"option_env! /* flag */ ("STRICT") == Some("1")"#,
        r#"std::env::var("STRICT").unwrap() == "1""#,
    ] {
        let p = Project::new(&format!(
            r#"let r = write(b"input"); if {condition} {{ r.unwrap(); }}"#
        ));
        let off = [("STRICT", std::ffi::OsStr::new("0"))];
        let on = [("STRICT", std::ffi::OsStr::new("1"))];
        p.run_with("", FAIL, 6, 6, &off);
        let hit = p.run_with("", FAIL, 6, 0, &off);
        assert_eq!(hit["incremental"]["reused"], 3);
        p.run_with("", FAIL, 7, 6, &on);
    }
}

#[test]
fn only_complete_real_pairs_are_reused_and_fresh_repeats_them_all() {
    let p = Project::new(r#"let _ = write(b"private_input"); let _ = write(&[1; size::N]);"#);
    let first = p.check(PARTIAL, 6, 8);
    assert_eq!(first["summary"]["held"], 1);
    assert_eq!(first["incremental"]["stored"], 4);
    assert_eq!(first["attempts"][1]["prefix_bytes"], 2);
    let hit = p.check(PARTIAL, 6, 0);
    assert_eq!(hit["incremental"]["reused"], 4);
    assert_eq!(hit["incremental"]["stored"], 0);
    for field in [
        "sites",
        "original_tests",
        "observations",
        "attempts",
        "summary",
    ] {
        assert_eq!(hit[field], first[field]);
    }
    p.run("--fresh", PARTIAL, 6, 8);
    p.check(PARTIAL, 6, 0);
    let default = p.run("", PARTIAL, 6, 0);
    assert!(default["incremental"]["reused"].as_u64().unwrap() > 0);
    p.check(&["--list"], 0, 0);
    let old = hit["sites"][0]["id"].as_str().unwrap();
    fs::write(
        p.root.join("src/lib.rs"),
        format!("#[doc = \"new contract\"]\n{WRITE}"),
    )
    .unwrap();
    let changed = p.check(&["--list"], 0, 0);
    assert_eq!(changed["summary"]["held"], 0);
    p.check(&["--run", "--id", old], 2, 0);
    p.check(PARTIAL, 6, 8);
    fs::write(
        p.root.join("src/lib.rs"),
        WRITE.replace("Ok(b.len())", "Ok(0)"),
    )
    .unwrap();
    assert_eq!(
        p.check(PARTIAL, 8, 8)["attempts"][0]["status"],
        "unconfirmed"
    );
    fs::remove_file(p.root.join("Cargo.lock")).unwrap();
    p.check(PARTIAL, 2, 0);
}

#[test]
fn external_diff_tests_dependency_and_lock_invalidate_the_same_site() {
    let p = Project::new("let _ = write(&[1; size::N]);");
    let patch = p.temp.path().join("outside.diff");
    let change = |old: &str, new: &str| {
        fs::write(
            &patch,
            format!("--- a/src/lib.rs\n+++ b/src/lib.rs\n@@ -1 +1 @@\n-{old}\n+{new}\n"),
        )
        .unwrap()
    };
    let args = [PARTIAL, &["--in-diff", patch.to_str().unwrap()]].concat();
    change("old", WRITE);
    p.check(&args, 6, 6);
    assert_eq!(p.check(&args, 6, 0)["incremental"]["reused"], 3);
    let copy = p.temp.path().join("relocated.diff");
    fs::copy(&patch, &copy).unwrap();
    let relocated = [PARTIAL, &["--in-diff", copy.to_str().unwrap()]].concat();
    assert_eq!(p.check(&relocated, 6, 0)["incremental"]["reused"], 3);
    change("different removed line", WRITE);
    p.check(&args, 6, 6);
    p.test("let _ = write(&[1; size::N + 1]);");
    assert_eq!(p.check(&args, 6, 6)["attempts"][0]["prefix_bytes"], 3);
    fs::write(p.root.join("size/src/lib.rs"), "pub const N: usize = 7;").unwrap();
    assert_eq!(p.check(&args, 6, 6)["attempts"][0]["prefix_bytes"], 4);
    let lock = p.root.join("Cargo.lock");
    fs::write(
        &lock,
        format!("# changed\n{}", fs::read_to_string(&lock).unwrap()),
    )
    .unwrap();
    p.check(&args, 6, 6);
    change("old", "mismatch");
    p.check(&args, 2, 0);
}

#[test]
fn selectors_actions_and_budgets_are_part_of_each_request() {
    let p = Project::new("let _ = write(&[0; 2]); let _ = write(&[0; 3]);");
    let preview = p.check(&["--list"], 0, 0);
    let id = preview["sites"][0]["id"].as_str().unwrap();
    let base = ["--run", "--id", id, "--nth", "1", "--action", "fail"];
    p.check(&base, 6, 6);
    p.check(&base, 6, 0);
    for filter in [
        ["--timeout", "179"],
        ["--package", "fixture"],
        ["--test", "client"],
        ["--limit", "2"],
        ["--file", "src/lib.rs"],
    ] {
        p.check(&[&base[..], &filter].concat(), 6, 6);
    }
    let mut changed = base;
    changed[4] = "2";
    p.check(&changed, 6, 6);
    changed[6] = "lose-response";
    p.check(&changed, 6, 6);
    for _ in 0..2 {
        let partial = p.check(&[FAIL, &["--limit", "1"]].concat(), 8, 6);
        assert_eq!(partial["summary"]["passed"], 1);
    }
}

#[test]
fn a_site_limit_cannot_restore_a_complete_selection() {
    let p = Project::new("let _ = write(&[0; 2]); let _ = fixture::save();");
    fs::write(
        p.root.join("src/lib.rs"),
        format!("{WRITE}\npub fn save() -> Result<(), String> {{ Ok(()) }}"),
    )
    .unwrap();
    p.check(FAIL, 6, 10);
    assert_eq!(p.check(FAIL, 6, 0)["incremental"]["reused"], 5);
    for _ in 0..2 {
        let one = p.check(&[FAIL, &["--limit", "1"]].concat(), 8, 6);
        assert_eq!(one["summary"]["discovered"], 2);
        assert_eq!(one["summary"]["selected"], 1);
        assert_eq!(one["summary"]["incomplete"], 1);
    }
}

#[test]
fn a_failed_unstable_unreached_or_unconfirmed_run_never_supplies_a_hit() {
    let p = Project::new("");
    for (body, code, runs, field, status) in [
        ("", 8, 4, "observations", "not_reached"),
        (
            "let _ = write(&[0,1][..(turn % 2) as usize]);",
            8,
            4,
            "observations",
            "unstable",
        ),
        (
            "let _ = write(&[0,1][..usize::from(turn >= 4)]);",
            8,
            6,
            "attempts",
            "unconfirmed",
        ),
        ("write(&[0]).unwrap();", 7, 6, "attempts", "failed"),
    ] {
        p.test(body);
        for _ in 0..2 {
            assert_eq!(p.check(FAIL, code, runs)[field][0]["status"], status);
        }
    }
    p.test("if let Ok(n) = write(&[0; 4]) { assert_eq!(n, 4); }");
    for _ in 0..2 {
        let mixed = p.check(&["--run"], 7, 10);
        assert_eq!(mixed["summary"]["passed"], 2);
        assert_eq!(mixed["summary"]["failed"], 1);
    }
    p.test("panic!();");
    for _ in 0..2 {
        assert_eq!(p.check(FAIL, 8, 2)["summary"]["attempted"], 0);
    }
    p.test("std::thread::sleep(std::time::Duration::from_secs(4));");
    for _ in 0..2 {
        let timed = p.check(&[FAIL, &["--timeout", "1"]].concat(), 124, 2);
        assert_eq!(timed["status"], "timeout");
    }
}

#[test]
fn checkpoints_only_save_work_on_explicit_resume_and_do_not_publish_partial_pairs() {
    let p = Project::new(r#"let _ = write(b"input");"#);
    let home = p.temp.path().join("cargo");
    let env = [("CARGO_HOME", home.as_os_str())];
    let limited = p.run_with("", &["--run", "--workspace", "--limit", "1"], 8, 6, &env);
    assert_eq!(limited["incremental"]["stored"], 0);
    assert_eq!(limited["resume"]["checkpointed"], true);
    let mut records = fs::read_dir(p.temp.path().join("cache")).unwrap();
    let marker = fs::read(records.next().unwrap().unwrap().path()).unwrap();
    assert!(records.next().is_none());
    let receipt: Value = serde_json::from_slice(&marker).unwrap();
    assert_eq!(
        receipt["result"],
        serde_json::json!({"fault_checkpoint": 1})
    );
    let prior = p.temp.path().join("request.json");
    fs::write(&prior, limited.to_string()).unwrap();
    let args = ["--run", "--resume", prior.to_str().unwrap()];
    // Fresh original, fresh observation and the two outstanding injection pairs.
    let resumed = p.run_with("", &args, 6, 8, &env);
    assert_eq!(resumed["resume"]["restored_attempts"], 1);
    assert_eq!(resumed["incremental"]["bypassed"], 4);
    assert_eq!(resumed["incremental"]["stored"], 0);
    let full = ["--run", "--workspace"];
    let first = p.run_with("", &full, 6, 10, &env);
    assert_eq!(first["incremental"]["stored"], 5);
    assert_eq!(first["attempts"], resumed["attempts"]);
    let hit = p.run_with("--incremental", &full, 6, 0, &env);
    assert_eq!(hit["incremental"]["reused"], 5);
    assert_eq!(
        hit["timing"]["attempt_ms"],
        serde_json::json!([null, null, null])
    );
    let fresh = p.run_with("--fresh", &args, 6, 10, &env);
    assert_eq!(fresh["resume"]["restored_attempts"], 0);
    assert_eq!(fresh["attempts"], resumed["attempts"]);
}
