use super::*;

#[test]
fn binary_mapping_requires_exact_artifacts_in_run_order_and_unique_basenames() {
    let artifact = |path: &str| {
        format!(
            r#"{{"reason":"compiler-artifact","profile":{{"test":true}},"executable":"{path}"}}"#
        )
    };
    let build = |a: &str, b: &str| {
        format!(
            "{}\n{}\n{{\"reason\":\"build-finished\",\"success\":true}}\nignored after build\n",
            artifact(a),
            artifact(b)
        )
    };
    let first = "     Running unittests src/lib.rs (target dir/first.exe)\r\n";
    let second = "     Running tests/client.rs (target dir/second.exe)\n";
    let stdout = build("target dir/second.exe", "target dir/first.exe");
    let order = |log: &str| binaries::order(stdout.as_bytes(), log.as_bytes());
    assert_eq!(
        order(&format!("warning: unrelated\n{first}{second}")).unwrap(),
        ["first.exe", "second.exe"]
    );
    let nested = "target dir (temp)/first.exe";
    let log = format!("Running tests/dir (copy)/client.rs ({nested})\n{second}");
    assert_eq!(
        binaries::order(
            build("target dir/second.exe", nested).as_bytes(),
            log.as_bytes()
        )
        .unwrap(),
        ["first.exe", "second.exe"]
    );
    for log in [
        String::new(),
        first.to_owned(),
        format!("{first}{first}{second}"),
        format!("{first}{second}").replace("target dir/first", "other/first"),
    ] {
        assert_eq!(order(&log), None);
    }
    for paths in [
        ["target dir/first.exe", "target dir/first.exe"],
        ["target dir/first.exe", "other/first.exe"],
    ] {
        let log = format!("{first}     Running tests/client.rs ({})\n", paths[1]);
        assert_eq!(
            binaries::order(build(paths[0], paths[1]).as_bytes(), log.as_bytes()),
            None
        );
    }
}

#[test]
fn a_label_must_run_in_the_recorded_suite_or_be_unique_without_a_mapping() {
    use crate::mutate::sandbox;

    let build = "{\"reason\":\"build-finished\",\"success\":true}\n";
    let suite = "running 1 test\ntest t ... ok\ntest result: ok. 1 passed; 0 failed; 0 ignored;\n";
    let ignored =
        "running 1 test\ntest t ... ignored\ntest result: ok. 0 passed; 0 failed; 1 ignored;\n";
    let output = sandbox::Run {
        code: Some(0),
        stdout: format!(
            "{build}{suite}{ignored}{}{}",
            suite.replace("t ...", "t - should panic ..."),
            suite.replace("t ...", "u ...")
        )
        .into_bytes(),
        ..sandbox::Run::default()
    };
    let Trial::Tests(suites) = cargo::from_run(output) else {
        panic!("invalid suite fixture");
    };
    let mut run = Run {
        suites,
        binaries: Some(vec![
            "one".into(),
            "ignored".into(),
            "three".into(),
            "other".into(),
        ]),
        calls: vec![Call {
            nth: 1,
            len: None,
            outcome: "returned".into(),
            test: Some("t".into()),
            binary: Some("three".into()),
        }],
    };
    assert!(run.unambiguous_callers());
    for binary in [Some("ignored"), Some("child"), None] {
        run.calls[0].binary = binary.map(String::from);
        assert!(!run.unambiguous_callers());
    }
    run.calls[0].test = Some("u".into());
    assert!(run.unambiguous_callers());
    run.calls[0].test = Some("t".into());
    run.calls[0].binary = Some("one".into());
    assert!(run.unambiguous_callers());
    run.binaries = None;
    assert!(!run.unambiguous_callers());
    run.suites.remove(2);
    assert!(run.unambiguous_callers());
}

#[test]
fn a_full_site_of_write_plans_fits_but_cumulative_rows_are_bounded() {
    use crate::fault::events::MAX_CALLS;

    let row = Attempt {
        target: Target {
            id: "a".repeat(64),
            nth: MAX_CALLS,
            action: "partial-write".into(),
            prefix_bytes: Some(usize::MAX / 2),
        },
        status: "passed".into(),
        failed_tests: vec![],
    };
    let largest = serde_json::to_vec(&row).unwrap().len() + u64::MAX.to_string().len() + 2;
    assert!(3 * MAX_CALLS * largest < MAX_BYTES);
    let mut left = MAX_BYTES;
    reserve_row_bytes(&mut left, 3 * MAX_CALLS * row.target.id.len()).unwrap();
    assert_eq!(reserve_row_bytes(&mut left, MAX_BYTES).unwrap_err().0, 3);
}

#[test]
fn all_successful_calls_after_the_old_cap_keep_their_numbers_and_write_lengths() {
    let calls: Vec<_> = (1..=4096)
        .map(|nth| Call {
            nth,
            len: Some(nth),
            outcome: if nth % 3 == 0 {
                "operation_error"
            } else {
                "returned"
            }
            .into(),
            test: None,
            binary: None,
        })
        .collect();
    let opts = |args: &[&str]| Options::parse(args.iter().map(Into::into).collect()).unwrap();
    let options = opts(&["--run", "--workspace"]);
    let all = plans(&calls, true, &options);
    assert_eq!(all.len(), (4096 - 4096 / 3) * 3 - 1);
    assert!(options.limit >= all.len());
    assert_eq!(all[0].label(), "fail");
    assert_eq!(all[1].label(), "lose-response");
    assert_eq!(all[2].nth, 2);
    assert!(all.iter().all(|p| p.nth % 3 != 0));
    let last = all.last().unwrap();
    assert_eq!(last.nth, 4096);
    assert_eq!(last.action, Action::PartialWrite(2048));
    assert_eq!(opts(&["--run", "--workspace", "--limit", "257"]).limit, 257);
    assert_eq!(opts(&["--run", "--package", "one"]).limit, 5);
}

// A measurement only. The production parser still rejects filtered test
// inventories, and the normal runner always runs all selected tests.
#[test]
#[ignore = "manual comparison of full and exact-test Cargo costs"]
fn compare_attempt_cost() {
    use crate::fault::source;
    use serde_json::json;
    use std::time::Duration;

    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("sample");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='cost'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("Cargo.lock"),
        "version=4\n[[package]]\nname='cost'\nversion='0.1.0'\n",
    )
    .unwrap();
    let options = Options::parse(["--run", "--lib"].map(Into::into).to_vec()).unwrap();
    // Compare the same test binary and call with and without unrelated work.
    for wait_ms in [0, 50] {
        let code = format!(
            r#"pub fn load() -> Result<u8, String> {{ Ok(9) }}
#[test] fn client() {{ if let Ok(n) = load() {{ assert_eq!(n, 9); }} }}
fn other() {{ std::thread::sleep(std::time::Duration::from_millis({wait_ms})); }}
#[test] fn a() {{ other(); }}
#[test] fn b() {{ other(); }}
#[test] fn c() {{ other(); }}
#[test] fn d() {{ other(); }}
"#
        );
        fs::write(root.join("src/lib.rs"), &code).unwrap();
        let sandbox = Sandbox::new(&root).unwrap();
        let site = source::discover("src/lib.rs", &code).unwrap().remove(0);
        let body = site.instrument(&code, RUNTIME).unwrap();
        let run = |plan: Option<Plan>, only: Option<&str>| {
            let work = sandbox.fresh().unwrap();
            fs::write(work.root().join(&site.file), &body).unwrap();
            let capture = Capture::new(&site.id, plan.map(|p| (p.nth, p.action))).unwrap();
            let mut cmd = options.command();
            cmd.env("CARGO_HOME", tmp.path().join("cargo"));
            capture.configure(&mut cmd);
            let (ran, filtered) = if let Some(test) = only {
                cmd.args(["--exact", test]);
                (1, 4)
            } else {
                (5, 0)
            };
            let output = work.run(cmd, Duration::from_secs(120)).unwrap();
            assert!(!output.truncated && !output.timed_out);
            assert_eq!(
                output.code,
                Some(0),
                "{}",
                String::from_utf8_lossy(&output.stderr)
            );
            let log = String::from_utf8(output.stdout).unwrap();
            assert!(log.contains("test client ... ok"));
            assert!(log.contains(&format!("test result: ok. {ran} passed; 0 failed; 0 ignored; 0 measured; {filtered} filtered out;")));
            capture.read().unwrap()
        };
        let before = run(None, None);
        assert_eq!(before, run(None, None));
        assert_eq!(before.len(), 1);
        let caller = before[0].test.as_deref().unwrap();
        assert_eq!(caller, "client");
        for round in 0..4 {
            for plan in plans(&before, site.write, &options) {
                for exact in [round % 2 == 1, round % 2 == 0] {
                    let start = Instant::now();
                    let first = run(Some(plan), exact.then_some(caller));
                    let mid = start.elapsed();
                    let second = run(Some(plan), exact.then_some(caller));
                    let pair = start.elapsed();
                    assert_eq!(first, second);
                    assert!(plan.observed(&before, &first));
                    println!(
                        "fault-cost {}",
                        json!({
                            "round": round, "action": plan.label(), "exact": exact,
                            "other_wait_ms": wait_ms, "pair_us": pair.as_micros(),
                            "runs_us": [mid.as_micros(), (pair-mid).as_micros()],
                        })
                    );
                }
            }
        }
    }
}
