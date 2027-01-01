//! A real registered consumer. Its execution log and cache live outside
//! both the project and its path dependencies.
use serde_json::Value;
use std::{fs, path::Path, process::Command};

const SOURCE: &str = r#"
use std::{fs::OpenOptions, io::Write};
use verificable::testing::{cases::Cases, schedule::Model, threads::Input};
fn mark(s: &str) {
    let mut log = OpenOptions::new().append(true).create(true).open("LOG").unwrap();
    write!(log, "{s}").unwrap();
}
struct Step(bool);
impl Model for Step {
    type Id = u8;
    type Failure = &'static str;
    fn runnable(&self) -> Option<Vec<u8>> { self.0.then(|| vec![0]) }
    fn step(&mut self, _: u8) -> Result<(), Self::Failure> {
        self.0 = false;
        if dependency::ALLOW { Ok(()) } else { Err("denied") }
    }
}
verificable::dst_test!(checked, model, verificable::requires!(|n: u64| n < 500).seed(42),
    { mark("M"); |_| Step(true) }, |s| s.0);
verificable::dst_test!(scoped, threads, Cases::fixed([()]),
    { mark("T"); include_str!("../mutex.rs") },
    |_| Input { initial: 2, amounts: vec![1, 1] },
    |_, e| { assert_eq!(e.states.last().unwrap().value, 0); Ok(()) });
"#;

const SIM: &str = r#"
use verificable::testing::sim;
verificable::dst_test!(controlled, sim, Cases::fixed([2u8]),
    { mark("S"); |n| async move { sim::observe(format!("{n}")); assert_eq!(n, 2); } });
"#;

const EXTRA: &str = r#"
verificable::dst_test!(empty, model, Cases::fixed([()]),
    { mark("E"); |_| Step(false) }, |s| s.0);
verificable::dst_test!(random, model,
    Cases::fixed([()]).seed(verificable::testing::schedule::Seed::Random),
    { mark("R"); |_| Step(true) }, |s| s.0);
"#;

const REAL: &str = r#"
verificable::dst_test!(real, tokio, Cases::fixed([()]),
    { mark("K"); |_| async {} });
verificable::dst_test!(cluster, turmoil, Cases::fixed([()]),
    |world, ()| { mark("H"); world.client("worker", async { Ok(()) }); });
"#;

#[test]
fn registered_scenarios_reuse_only_confirmed_controlled_successes() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    let dependency = dir.path().join("dependency");
    let log = dir.path().join("runs");
    let cache = std::path::absolute(dir.path().join("cache")).unwrap();
    let suite = root.join("tests/verificable_dst.rs");
    fs::create_dir_all(root.join("tests")).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    fs::write(
        root.join("mutex.rs"),
        include_str!("../examples/refund_schedule/mutex.rs"),
    )
    .unwrap();
    fs::create_dir_all(dependency.join("src")).unwrap();
    fs::write(
        dependency.join("Cargo.toml"),
        "[package]\nname='dependency'\nversion='0.1.0'\nedition='2021'\n",
    )
    .unwrap();
    let policy = dependency.join("src/lib.rs");
    fs::write(&policy, "pub const ALLOW: bool = true;").unwrap();
    // Default offline builds need not have downloaded Tokio.
    let (features, sim, real, controlled, retry) = if cfg!(feature = "tokio") {
        ("'tokio'", SIM, REAL, "MTS", "ERKH")
    } else {
        ("", "", "", "MT", "ER")
    };
    let manifest = format!(
        "[package]\nname='consumer'\nversion='0.1.0'\nedition='2021'\n[dev-dependencies]\n\
         dependency={{path='../dependency'}}\nverificable={{path={:?},features=[{features}]}}\n",
        env!("CARGO_MANIFEST_DIR")
    );
    fs::write(root.join("Cargo.toml"), &manifest).unwrap();
    let source = format!("{SOURCE}{sim}").replace("\"LOG\"", &format!("{log:?}"));
    fs::write(&suite, &source).unwrap();
    assert!(
        Command::new(env!("CARGO"))
            .args(["generate-lockfile", "--offline"])
            .current_dir(&root)
            .status()
            .unwrap()
            .success()
    );

    let run_at = |project: &Path, results: &Path, args: &[&str], code: i32, expected: &str| {
        fs::write(&log, "").unwrap();
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .args(["test", "--json", "--verbose"])
            .args(args)
            .env("VERIFICABLE_INCREMENTAL_DIR", results)
            .current_dir(project)
            .output()
            .unwrap();
        let trace = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(code), "{trace}");
        assert_eq!(fs::read_to_string(&log).unwrap(), expected);
        assert!(trace.contains("[metadata]"));
        if code == 6 {
            assert_eq!(trace.contains("[dst-build]"), !expected.is_empty());
        }
        serde_json::from_slice::<Value>(&output.stdout).unwrap()
    };
    let run = |args: &[&str], code, expected: &str| run_at(&root, &cache, args, code, expected);
    let reuse = &["--incremental"];
    let cold = run(reuse, 6, controlled);
    assert_eq!(cold["incremental"]["executed"], controlled.len());
    let warm = run(&[], 6, "");
    assert_eq!(cold["files"], warm["files"]);
    assert_eq!(warm["incremental"]["reused"], controlled.len());
    assert_eq!(
        run(&["--fresh"], 6, controlled)["incremental"]["executed"],
        controlled.len()
    );
    assert_eq!(run(reuse, 6, "")["files"], cold["files"]);

    // A new CI runner can restore these records at different absolute
    // checkout and cache paths. Cargo still validates the current target.
    let relocated = dir.path().join("other checkout");
    let restored = dir.path().join("restored");
    fs::rename(&root, &relocated).unwrap();
    fs::rename(&cache, &restored).unwrap();
    let moved = run_at(&relocated, &restored, &[], 6, "");
    assert_eq!(moved["incremental"]["reused"], controlled.len());
    assert_eq!(moved["files"], cold["files"]);
    fs::rename(&relocated, &root).unwrap();
    fs::rename(&restored, &cache).unwrap();

    let override_seed = run(
        &["--incremental", "--seed", "0", "--cases", "3"],
        6,
        controlled,
    );
    let targets = &override_seed["files"][1]["targets"];
    assert_eq!(targets[0]["dst"]["seed"], 0);
    assert_eq!(targets[0]["dst"]["inputs"], 3);
    assert_eq!(targets[1]["dst"]["inputs"], 1);

    fs::write(
        &suite,
        source.replace(
            "verificable::dst_test!",
            "#[cfg(any())] verificable::dst_test!",
        ),
    )
    .unwrap();
    run(reuse, 2, "");
    fs::write(&suite, &source).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        format!("{manifest}\n[[test]]\nname='verificable_dst'\nharness=false\n"),
    )
    .unwrap();
    run(reuse, 2, "");
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    // The direct declarations are unchanged, but libtest lists an extra name.
    fs::write(
        &suite,
        format!("{source}\nmod hidden {{ #[test] fn __verificable_dst() {{}} }}"),
    )
    .unwrap();
    run(reuse, 2, "");

    fs::write(&suite, format!("{source}{EXTRA}{real}")).unwrap();
    let all = format!("{controlled}{retry}");
    let mixed = run(reuse, 8, &all);
    assert_eq!(mixed["incremental"]["bypassed"], retry.len() - 1);
    let partial = run(reuse, 8, retry);
    assert_eq!(partial["incremental"]["reused"], controlled.len());
    assert_eq!(partial["incremental"]["executed"], 1);
    assert_eq!(
        partial["files"][1]["targets"][controlled.len()]["status"],
        "incomplete"
    );

    fs::write(&policy, "pub const ALLOW: bool = false;").unwrap();
    let failed = run(reuse, 7, &all);
    assert_eq!(failed["incremental"]["reused"], 0);
    assert_eq!(
        run(reuse, 7, &format!("M{retry}"))["incremental"]["reused"],
        controlled.len() - 1
    );
    let token = failed["files"][1]["targets"][0]["failure"]["replay"]
        .as_str()
        .unwrap();
    let replay = run(&["--incremental", "--dst-replay", token], 7, "M");
    assert_eq!(replay["incremental"]["bypassed"], 1);
    assert_eq!(
        replay["files"][0]["targets"][0]["failure"]["reproduced"],
        true
    );
}
