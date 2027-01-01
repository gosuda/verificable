use super::*;

fn args() -> Vec<OsString> {
    ["--workspace", "--timeout", "30", "--limit", "3", "--json"]
        .map(Into::into)
        .into()
}

#[test]
fn only_the_requested_timeout_is_part_of_the_cache_key() {
    let mut options = Options::parse(args()).unwrap();
    let key = serde_json::to_vec(&options).unwrap();
    assert_eq!(options.remaining(), Duration::from_secs(30));
    options.deadline = Some(Instant::now() + Duration::from_secs(60));
    assert_eq!(options.remaining(), Duration::from_secs(30));
    options.deadline = Some(Instant::now() + Duration::from_secs(5));
    assert!(options.remaining() <= Duration::from_secs(5));
    options.deadline = Some(Instant::now());
    assert!(options.remaining().is_zero());
    assert_eq!(key, serde_json::to_vec(&options).unwrap());
    options.timeout = Duration::from_secs(29);
    assert_ne!(key, serde_json::to_vec(&options).unwrap());
}

#[test]
fn an_expired_budget_and_bad_options_still_return_reports() {
    let expired = for_check(args(), Instant::now()).unwrap();
    assert_eq!(expired["scope"]["workspace"], true);
    assert_eq!(expired["selection"]["limit"], 3);
    assert_eq!(expired["status"], "timeout");
    assert_eq!(expired["exit_code"], 124);
    assert_eq!(expired["summary"]["attempted"], 0);
    assert!(expired.get("cause").is_none());

    let invalid = || vec!["--timeout".into(), "0".into(), "--json".into()];
    let error = for_check(invalid(), Instant::now()).unwrap();
    assert_eq!(error["status"], "input_error");
    assert_eq!(error["exit_code"], 2);
    assert_eq!(error, evaluate(invalid(), None).json());
}

#[cfg(unix)]
#[test]
fn shared_deadline_preserves_misses_and_stops_new_edits() {
    use std::os::unix::fs::PermissionsExt;

    // Run the same test in a child to isolate PATH, CARGO and the project root.
    const CHILD: &str = "VERIFICABLE_MUTATE_CHECK_CHILD";
    if env::var_os(CHILD).is_some() {
        let mut flags = args();
        flags.extend(["--in-diff".into(), "../PRIVATE.diff".into()]);
        // Leave ample time for discovery and four short subprocesses even
        // when the test suite is compiling other projects concurrently.
        let run = || for_check(flags.clone(), Instant::now() + Duration::from_secs(10)).unwrap();
        let report = run();
        assert_eq!(report["status"], "timeout", "{report}");
        assert_eq!(report["exit_code"], 124);
        assert_eq!(report["selection"]["diff"], true);
        assert_eq!(report["baseline"]["status"], "passed", "{report}");
        assert_eq!(report["summary"]["attempted"], 2);
        assert_eq!(report["summary"]["missed"], 1);
        assert_eq!(report["summary"]["timeout"], 1);
        assert_eq!(report["summary"]["not_run"], 1);
        assert_eq!(report["mutants"][0]["status"], "missed");
        assert_eq!(report["mutants"][1]["status"], "timeout");
        assert_eq!(report["mutants"][2]["status"], "not_run");

        let failed = run();
        assert_eq!(failed["status"], "tool_error");
        assert_eq!(failed["exit_code"], 3);
        assert_eq!(failed["cause"], "disk_full");
        assert!(!failed.to_string().contains("PRIVATE"));
        assert_eq!(failed, evaluate(flags, None).json());
        return;
    }

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("project");
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(dir.path().join("PRIVATE.diff"), "").unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2021'\n[workspace]\n",
    )
    .unwrap();
    fs::write(
        root.join("src/lib.rs"),
        "pub fn cap(input: i8) -> i8 {\n    input.min(1)\n}\n",
    )
    .unwrap();
    let rows = [-1, 0, 1].map(|v| {
        let label = format!("replace cap -> i8 with {v}");
        serde_json::json!({
            "name":format!("src/lib.rs:2:5: {label}"), "package":"sample", "file":"src/lib.rs",
            "function":{"function_name":"cap","return_type":"-> i8",
                "span":{"start":{"line":1,"column":1},"end":{"line":3,"column":2}}},
            "genre":"FnValue","replacement":v.to_string(),
            "span":{"start":{"line":2,"column":5},"end":{"line":2,"column":17}},
            "diff":format!("--- src/lib.rs\n+++ {label}\n@@ -2 +2 @@\n-    input.min(1)\n+    {v} /* ~ changed by cargo-mutants ~ */\n")
        })
    });
    let script = |name: &str, source: &str| {
        let file = dir.path().join(name);
        fs::write(&file, source).unwrap();
        fs::set_permissions(&file, fs::Permissions::from_mode(0o700)).unwrap();
        file
    };
    script(
        "cargo-mutants",
        &format!(
            "#!/bin/sh\nif [ \"$2\" = --version ]; then echo '{BACKEND}'; exit; fi\ncat <<'END'\n{}\nEND\n",
            serde_json::json!(rows)
        ),
    );
    // Two original passes, two passes on one edit, then a stalled build.
    // Both later invocations fail on the first baseline build.
    let cargo = script(
        "trial.sh",
        r#"#!/bin/sh
printf x >> "$0.calls"
case "$(cat "$0.calls")" in
    xxxxx) sleep 20 ;;
    xxxxxx*) echo 'error: /PRIVATE: No space left on device' >&2; exit 101 ;;
esac
echo '{"reason":"build-finished","success":true}'
echo 'running 1 test'
echo 'test check ... ok'
echo 'test result: ok. 1 passed; 0 failed; 0 ignored;'
"#,
    );
    let path = env::var_os("PATH").unwrap();
    let search = std::iter::once(dir.path().to_owned()).chain(env::split_paths(&path));
    let output = Command::new(env::current_exe().unwrap())
        .current_dir(root)
        .env("PATH", env::join_paths(search).unwrap())
        .env("CARGO", cargo)
        .env(CHILD, "1")
        .args([
            "--nocapture",
            "--exact",
            "mutate::check_tests::shared_deadline_preserves_misses_and_stops_new_edits",
        ])
        .output()
        .unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(
        fs::read(dir.path().join("trial.sh.calls")).unwrap(),
        b"xxxxxxx"
    );
    let stdout = String::from_utf8(output.stdout).unwrap();
    assert!(!stdout.contains("verificable.mutate"));
    assert!(!stdout.contains("Cargo mutation test"));
    assert!(!stdout.contains("PRIVATE"));
    assert!(output.stderr.is_empty());
}
