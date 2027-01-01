use super::*;

#[test]
fn all_successful_calls_after_the_old_cap_keep_their_numbers_and_write_lengths() {
    let calls: Vec<_> = (1..=1024)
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
        })
        .collect();
    let opts = |args: &[&str]| Options::parse(args.iter().map(Into::into).collect()).unwrap();
    let options = opts(&["--run", "--workspace"]);
    let all = plans(&calls, true, &options);
    assert_eq!(all.len(), (1024 - 1024 / 3) * 3 - 1);
    assert!(options.limit >= all.len());
    assert_eq!(all[0].label(), "fail");
    assert_eq!(all[1].label(), "lose-response");
    assert_eq!(all[2].nth, 2);
    assert!(all.iter().all(|p| p.nth % 3 != 0));
    let last = all.last().unwrap();
    assert_eq!(last.nth, 1024);
    assert_eq!(last.action, Action::PartialWrite(512));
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
