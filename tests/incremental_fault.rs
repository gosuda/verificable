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
        let log = self.temp.path().join("runs");
        fs::write(&log, "").unwrap();
        let result = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(&self.root)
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
            if code == 6 {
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
fn only_complete_real_pairs_are_reused_and_fresh_repeats_them_all() {
    let p = Project::new(r#"let _ = write(b"private_input"); let _ = write(&[1; size::N]);"#);
    let first = p.check(PARTIAL, 6, 8);
    assert_eq!(first["summary"]["held"], 1);
    assert_eq!(first["attempts"][1]["prefix_bytes"], 2);
    let hit = p.check(PARTIAL, 6, 0);
    assert_eq!(hit["incremental"]["reused"], 4);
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
