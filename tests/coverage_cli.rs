//! Acceptance checks use the real native test harness, including its private
//! Cargo workspace. Install the active compiler's llvm-tools-preview component
//! to run the measurement checks. CI can require it with VERIFICABLE_REQUIRE_COVERAGE.
use serde_json::{Value, json};
use std::{
    env, fs,
    path::{Path, PathBuf},
    process::{Command, Output},
};

const SOURCE: &str = include_str!("coverage/branch.rs");

fn available() -> bool {
    let library = Command::new("rustc")
        .args(["--print", "target-libdir"])
        .output()
        .unwrap();
    assert!(library.status.success());
    let library = String::from_utf8(library.stdout).unwrap();
    let bin = Path::new(library.trim()).parent().unwrap().join("bin");
    let found = ["llvm-cov", "llvm-profdata"].iter().all(|tool| {
        bin.join(format!("{tool}{}", env::consts::EXE_SUFFIX))
            .is_file()
    });
    assert!(
        found || env::var_os("VERIFICABLE_REQUIRE_COVERAGE").is_none(),
        "install llvm-tools-preview for the active Rust compiler"
    );
    found
}

struct Example {
    _root: verificable::Workspace,
    path: PathBuf,
}

impl Example {
    fn new(source: &str) -> Self {
        let root = verificable::Workspace::create(None).unwrap();
        let path = root.dir().join("project");
        fs::create_dir(&path).unwrap();
        fs::write(path.join("input.rs"), source).unwrap();
        Self { _root: root, path }
    }

    fn command(&self) -> Command {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        cmd.current_dir(&self.path)
            .env("VERIFICABLE_INCREMENTAL", "on")
            .env(
                "VERIFICABLE_INCREMENTAL_DIR",
                self.path.parent().unwrap().join("cache"),
            )
            .args(["verificable", "test", "--seed", "82"]);
        cmd
    }

    fn run(&self, args: &[&str], code: i32) -> Output {
        let output = self.command().args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        output
    }

    fn json(&self, args: &[&str], code: i32) -> Value {
        let output = self.run(&[&["--json"][..], args].concat(), code);
        let value: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(value["exit_code"], code, "{value}");
        assert_eq!(value["verified"], code == 0, "{value}");
        value
    }
}

#[test]
fn exact_original_lines_across_text_json_lcov_and_a_contract_edit() {
    let example = Example::new(SOURCE);
    if !available() {
        let report = example.json(&["--coverage", "--lcov", "none.info", "input.rs"], 6);
        missing(
            &report["code_coverage"],
            "unavailable",
            "rustup component add llvm-tools-preview",
        );
        assert_eq!(report["targets"][0]["methods"][0]["inputs"], 255);
        assert_eq!(report["lcov"]["status"], "not_written");
        assert!(!example.path.join("none.info").exists());
        return;
    }
    let args = ["--coverage", "input.rs"];
    let baseline = example.json(&["input.rs"], 6);
    assert!(baseline.get("code_coverage").is_none());
    assert!(baseline["targets"][0].get("code_coverage").is_none());
    assert_eq!(baseline["incremental"]["stored"], 1, "{baseline}");
    let warm = example.json(&["input.rs"], 6);
    assert_eq!(warm["incremental"]["reused"], 1, "{warm}");
    let first = example.json(&["--coverage", "--lcov", "hits.info", "input.rs"], 6);
    let again = example.json(&["--coverage", "--fresh", "input.rs"], 6);
    assert_eq!(again["incremental"]["stored"], 0);
    assert_eq!(again["incremental"]["bypassed"], 1);
    assert_eq!(example.json(&["input.rs"], 6)["incremental"]["reused"], 1);
    assert_eq!(first["incremental"]["reused"], 0);
    assert_eq!(first["incremental"]["stored"], 0);
    assert_eq!(first["incremental"]["bypassed"], 1);
    assert_eq!(
        first["targets"][0]["methods"],
        baseline["targets"][0]["methods"]
    );
    assert_eq!(first["targets"], again["targets"]);
    let coverage = &first["targets"][0]["code_coverage"];
    assert_eq!(coverage["status"], "measured", "{first}");
    assert_eq!(coverage["methods"], json!(["pbt"]));
    assert_eq!(coverage["uncovered"], json!([{"start":6,"end":7}]));
    assert!(coverage["reason"].is_null());
    assert_eq!(first["code_coverage"]["lines"], coverage["lines"]);
    assert_eq!(first["code_coverage"]["regions"], coverage["regions"]);
    let text = String::from_utf8(example.run(&args, 6).stdout).unwrap();
    let pair = |kind: &str| {
        format!(
            "{kind}={}/{}",
            coverage[kind]["covered"], coverage[kind]["total"]
        )
    };
    for field in [
        "code_coverage",
        &pair("lines"),
        &pair("regions"),
        "uncovered=6-7",
    ] {
        assert!(text.contains(field), "{text}");
    }
    let lcov = fs::read_to_string(example.path.join("hits.info")).unwrap();
    assert!(lcov.contains("SF:input.rs\n"), "{lcov}");
    assert!(lcov.contains("DA:6,0\nDA:7,0\n"), "{lcov}");
    assert!(!lcov.contains("subject.rs"));
    assert!(!lcov.contains("DA:2,"));
    assert!(!lcov.contains("DA:3,"));
    assert!(lcov.ends_with("end_of_record\n"));
    fs::write(
        example.path.join("input.rs"),
        SOURCE.replace("x < 127", "x <= 127"),
    )
    .unwrap();
    let changed = example.json(&args, 6);
    let covered = &changed["targets"][0]["code_coverage"];
    assert_eq!(covered["uncovered"], json!([]), "{changed}");
    assert_eq!(covered["lines"]["covered"], covered["lines"]["total"]);
    assert_eq!(covered["regions"]["covered"], covered["regions"]["total"]);
    let text = String::from_utf8(example.run(&args, 6).stdout).unwrap();
    assert!(!text.contains("uncovered=6-7"));
}

fn target<'a>(report: &'a Value, name: &str) -> &'a Value {
    report["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("missing {name} in {report}"))
}

fn missing(coverage: &Value, status: &str, reason: &str) {
    assert_eq!(coverage["status"], status, "{coverage}");
    assert!(
        coverage["reason"].as_str().unwrap().contains(reason),
        "{coverage}"
    );
    for field in ["lines", "regions", "uncovered"] {
        assert_eq!(coverage.get(field), Some(&Value::Null), "{coverage}");
    }
    assert_eq!(coverage["methods"], json!([]));
}

#[test]
fn a_contract_call_cannot_cover_the_branch_excluded_by_requires() {
    if !available() {
        return;
    }
    let source = SOURCE.replace("result > 0", "result > 0 && adjust(127) == 128");
    let example = Example::new(&source);
    let baseline = example.json(&["input.rs"], 6);
    let result = example.json(&["--coverage", "--lcov", "contract.info", "input.rs"], 6);
    let adjust = target(&result, "adjust");
    assert_eq!(adjust["methods"], target(&baseline, "adjust")["methods"]);
    assert_eq!(adjust["methods"][0]["inputs"], 255);
    for row in [adjust, &result] {
        missing(&row["code_coverage"], "incomplete", "contract");
    }
    assert_eq!(result["lcov"]["status"], "not_written");
    assert!(!example.path.join("contract.info").exists());
}

#[test]
fn file_and_lcov_include_calls_between_measured_targets_only() {
    if !available() {
        return;
    }
    let source = include_str!("coverage/helper.rs");
    let example = Example::new(source);
    let args = ["--coverage", "--cases", "24", "input.rs"];
    let result = example.json(&[&["--lcov", "hits.info"][..], &args].concat(), 6);
    let helper = target(&result, "helper");
    assert_eq!(helper["max_length"], 300);
    assert_eq!(
        helper["code_coverage"]["uncovered"],
        json!([{"start":3,"end":4}])
    );
    let file = &result["code_coverage"];
    assert_eq!(file["status"], "measured", "{result}");
    assert_eq!(file["uncovered"], json!([]));
    for kind in ["lines", "regions"] {
        assert_eq!(file[kind]["covered"], file[kind]["total"]);
    }
    let trace = fs::read_to_string(example.path.join("hits.info")).unwrap();
    assert!(trace.contains("DA:3,256\nDA:4,256\n"), "{trace}");

    // Selecting the caller alone cannot put an unselected helper into LCOV.
    let one = example.json(
        &[&["--function", "caller", "--lcov", "one.info"][..], &args].concat(),
        6,
    );
    assert_eq!(
        one["code_coverage"],
        target(&one, "caller")["code_coverage"]
    );
    let trace = fs::read_to_string(example.path.join("one.info")).unwrap();
    assert!(!trace.contains("DA:3,"), "{trace}");
}

#[test]
fn a_contract_only_helper_visit_does_not_enter_the_file_or_lcov() {
    if !available() {
        return;
    }
    let source = include_str!("coverage/helper.rs").replace(
        "pub fn caller(x: i8) -> usize {\n    helper(&[x as u8; 301])",
        "#[hax_lib::requires(helper(&[0; 301]) == 99)]\npub fn caller(x: i8) -> i8 {\n    x",
    );
    let example = Example::new(&source);
    let result = example.json(
        &[
            "--coverage",
            "--cases",
            "24",
            "--lcov",
            "partial.info",
            "input.rs",
        ],
        6,
    );
    let helper = &target(&result, "helper")["code_coverage"];
    assert_eq!(helper["status"], "measured", "{result}");
    missing(
        &target(&result, "caller")["code_coverage"],
        "incomplete",
        "contract",
    );
    let file = &result["code_coverage"];
    assert_eq!(file["status"], "incomplete");
    assert_eq!(file["lines"], helper["lines"]);
    assert_eq!(file["uncovered"], json!([{"start":3,"end":4}]));
    assert_eq!(result["lcov"]["status"], "written");
    let trace = fs::read_to_string(example.path.join("partial.info")).unwrap();
    assert!(trace.contains("DA:3,0\nDA:4,0\n"), "{trace}");
    assert!(!trace.contains("DA:11,"), "{trace}");
}

#[test]
fn mixed_file_keeps_proof_and_miri_separate_and_deduplicates_physical_lines() {
    if !available() {
        return;
    }
    // The UTF-8 BOM and CRLFs affect byte offsets, and rustc reports byte
    // columns after non-ASCII text on the same line.
    let source = include_str!("coverage/mixed.rs")
        .replace("pub fn safe", "/* 한글 */ pub fn safe")
        .replace('\n', "\r\n");
    let example = Example::new(&format!("\u{feff}{source}"));
    let args = ["--miri-cases", "1", "--coverage", "input.rs"];
    let report = example.json(&[&["--lcov", "mixed.info"][..], &args].concat(), 8);
    let text = String::from_utf8(example.run(&args, 8).stdout).unwrap();
    assert_eq!(report["verified"], false);
    assert_eq!(report["file_verified"], false);
    assert_eq!(target(&report, "half")["status"], "proof_required");
    missing(
        &target(&report, "half")["code_coverage"],
        "not_run",
        "proof",
    );
    for name in ["safe", "raw", "later"] {
        let coverage = &target(&report, name)["code_coverage"];
        assert_eq!(coverage["status"], "measured", "{report}");
        assert_eq!(coverage["methods"], json!(["pbt"]));
        assert_eq!(coverage["uncovered"], json!([]));
        assert_eq!(coverage["lines"]["covered"], coverage["lines"]["total"]);
    }
    assert_eq!(target(&report, "raw")["methods"][1]["name"], "miri");
    assert!(
        target(&report, "raw")["code_coverage"]["excluded"]
            .as_array()
            .unwrap()
            .contains(&json!("miri"))
    );
    assert_eq!(target(&report, "later")["classes"], json!(["async"]));
    let branch = &target(&report, "branch")["code_coverage"];
    assert_eq!(branch["uncovered"], json!([{"start":7,"end":7}]));
    let file = &report["code_coverage"];
    let totals = |kind: &str| {
        ["safe", "raw", "branch", "later"]
            .iter()
            .map(|name| {
                target(&report, name)["code_coverage"][kind]["total"]
                    .as_u64()
                    .unwrap()
            })
            .sum::<u64>()
    };
    assert_eq!(file["lines"]["total"], totals("lines") - 1);
    assert_eq!(file["regions"]["total"], totals("regions"));
    let rows: Vec<_> = text
        .lines()
        .filter(|line| line.contains("code_coverage"))
        .collect();
    assert_eq!(rows.len(), 6, "{text}");
    for (row, entry) in rows.iter().zip(
        report["targets"]
            .as_array()
            .unwrap()
            .iter()
            .chain([&report]),
    ) {
        let coverage = &entry["code_coverage"];
        assert!(
            row.contains(&format!("status={}", coverage["status"].as_str().unwrap())),
            "{text}"
        );
        if coverage["lines"].is_object() {
            for kind in ["lines", "regions"] {
                assert!(
                    row.contains(&format!(
                        "{kind}={}/{}",
                        coverage[kind]["covered"], coverage[kind]["total"]
                    )),
                    "{text}"
                );
            }
        }
    }
    assert!(
        text.contains("miri") && text.contains("uncovered=7"),
        "{text}"
    );
    let trace = fs::read_to_string(example.path.join("mixed.info")).unwrap();
    assert_eq!(trace.matches("DA:2,").count(), 1, "{trace}");
    assert!(!trace.contains("DA:17,"), "{trace}");
    assert_eq!(trace.matches("DA:").count() as u64, totals("lines") - 1);
}

#[test]
fn failure_shrinking_crash_and_replay_never_contribute_hits() {
    let example = Example::new(
        r"
#[hax_lib::ensures(|r| r < 50)]
pub fn fails(x: i32) -> i32 { x }
pub fn quits(x: i8) -> i8 { if x == 0 { std::process::exit(19); } x }
pub fn succeeds(x: i8) -> i8 { x }
",
    );
    let baseline = example.json(&["input.rs"], 7);
    let report = example.json(&["--coverage", "--lcov", "mixed.info", "input.rs"], 7);
    for name in ["fails", "quits", "succeeds"] {
        let original = target(&baseline, name);
        let measured = target(&report, name);
        for field in ["status", "failure", "methods"] {
            assert_eq!(measured[field], original[field], "{report}");
        }
    }
    let failed = target(&report, "fails");
    assert!(
        failed["failure"]["input"]["x"]
            .as_str()
            .unwrap()
            .parse::<i32>()
            .unwrap()
            >= 50
    );
    assert_eq!(failed["failure"]["shrunk"], true);
    missing(&failed["code_coverage"], "incomplete", "shrinking");
    let crashed = target(&report, "quits");
    assert_eq!(crashed["failure"]["kind"], "crashed");
    missing(&crashed["code_coverage"], "incomplete", "crashed");
    assert_eq!(report["code_coverage"]["status"], "incomplete");
    if available() {
        assert_eq!(report["lcov"]["status"], "written");
        assert_eq!(
            target(&report, "succeeds")["code_coverage"]["status"],
            "measured"
        );
        let lcov = fs::read_to_string(example.path.join("mixed.info")).unwrap();
        assert!(lcov.contains("DA:5,256\n"), "{lcov}");
        assert_eq!(lcov.matches("DA:").count(), 1, "{lcov}");
    }
    let token = failed["failure"]["replay"].as_str().unwrap();
    let replay = example.json(
        &[
            "--coverage",
            "--function",
            "fails",
            "--replay",
            token,
            "--lcov",
            "replay.info",
            "input.rs",
        ],
        7,
    );
    missing(&replay["code_coverage"], "not_run", "replay");
    missing(&replay["targets"][0]["code_coverage"], "not_run", "replay");
    assert!(!example.path.join("replay.info").exists());
    assert_eq!(replay["lcov"]["status"], "not_written");
}

#[test]
fn timeout_and_build_failure_have_no_counts() {
    for (source, code, status, reason) in [
        (
            "pub fn slow(x: i8) -> i8 { std::thread::sleep(std::time::Duration::from_secs(30)); x }",
            124,
            "incomplete",
            "time",
        ),
        (
            "pub fn broken(x: i8) -> i8 { false }",
            3,
            "unavailable",
            "compile",
        ),
    ] {
        let example = Example::new(source);
        let mut args = vec!["--coverage", "--lcov", "none.info", "input.rs"];
        if code == 124 {
            args.extend(["--timeout", "5"]);
        }
        let report = example.json(&args, code);
        missing(&report["code_coverage"], status, reason);
        missing(&report["targets"][0]["code_coverage"], status, reason);
        assert!(!example.path.join("none.info").exists());
        assert_eq!(report["lcov"]["status"], "not_written");
        if code == 3 {
            assert_eq!(report["error"]["stage"], "test-build");
            assert_eq!(report["error"], example.json(&["input.rs"], code)["error"]);
        }
    }
}

#[test]
fn unsupported_filtered_and_proof_only_targets_do_not_imply_zero_coverage() {
    let example = Example::new(
        r"
pub fn half(x: u8) -> u8 { x / 2 }
pub fn unknown(x: *const i8) -> i8 { 0 }
#[hax_lib::requires(x > 0 && x < 0)]
pub fn filtered(x: i8) -> i8 { x }
",
    );
    let report = example.json(&["--coverage", "input.rs"], 8);
    for (name, reason) in [
        ("half", "proof"),
        ("unknown", "unsupported"),
        ("filtered", "rejected"),
    ] {
        missing(&target(&report, name)["code_coverage"], "not_run", reason);
    }
    missing(&report["code_coverage"], "not_run", "generated");
    let args = ["--function", "half", "--pbt", "--coverage", "input.rs"];
    let sample = example.json(&args, 6);
    assert_eq!(sample["targets"][0]["status"], "tested");
    if available() {
        assert_eq!(sample["code_coverage"]["status"], "measured", "{sample}");
    }
}

#[test]
fn project_counts_each_source_path_once_and_keeps_equal_line_numbers_distinct() {
    if !available() {
        return;
    }
    let example = Example::new("mod left; #[path = \"left.rs\"] mod alias; mod right; mod empty;");
    fs::write(example.path.join("Cargo.toml"), "[package]\nname='coverage_fixture'\nversion='0.0.0'\nedition='2024'\n[lib]\npath='input.rs'\n[workspace]\n").unwrap();
    for file in ["left.rs", "right.rs"] {
        fs::write(example.path.join(file), SOURCE).unwrap();
    }
    fs::write(example.path.join("empty.rs"), "// No test targets here.\n").unwrap();
    let result = example.json(&["--coverage", "--lcov", "project.info"], 6);
    assert_eq!(result["scope"], "project");
    assert_eq!(result["incremental"]["bypassed"], 2);
    let files = result["files"].as_array().unwrap();
    assert_eq!(files.len(), 4, "{result}");
    let get = |name: &str| files.iter().find(|file| file["path"] == name).unwrap();
    missing(&get("empty.rs")["code_coverage"], "not_run", "generated");
    let top = &result["code_coverage"];
    assert_eq!(top["status"], "measured", "{result}");
    assert!(top["uncovered"].is_null());
    let left = &get("left.rs")["code_coverage"];
    let right = &get("right.rs")["code_coverage"];
    assert_eq!(left, right);
    assert_eq!(left["uncovered"], json!([{"start":6,"end":7}]));
    for kind in ["lines", "regions"] {
        for count in ["total", "covered"] {
            assert_eq!(top[kind][count], 2 * left[kind][count].as_u64().unwrap());
        }
    }
    let trace = fs::read_to_string(example.path.join("project.info")).unwrap();
    assert_eq!(trace.matches("end_of_record").count(), 2, "{trace}");
    assert_eq!(trace.matches("SF:left.rs\n").count(), 1, "{trace}");
    assert_eq!(trace.matches("SF:right.rs\n").count(), 1, "{trace}");
    assert_eq!(trace.matches("DA:6,0\n").count(), 2);
    let output = example.run(&["--coverage", "--verbose"], 6);
    let log = String::from_utf8(output.stderr).unwrap();
    assert_eq!(log.matches("[test-build]").count(), 2, "{log}");
    assert!(
        log.rfind("[test-build]").unwrap() < log.find("[coverage-libdir]").unwrap(),
        "{log}"
    );
    let text = String::from_utf8(output.stdout).unwrap();
    let summary = text
        .lines()
        .find(|line| line.starts_with("project code_coverage "))
        .unwrap();
    assert!(
        summary.contains(&format!(
            "lines={}/{}",
            top["lines"]["covered"], top["lines"]["total"]
        )),
        "{text}"
    );
    assert!(
        summary.contains(&format!(
            "regions={}/{}",
            top["regions"]["covered"], top["regions"]["total"]
        )),
        "{text}"
    );
}

#[test]
fn export_never_overwrites_a_file_or_changes_the_exit_code() {
    let example = Example::new(SOURCE);
    for args in [
        &["--lcov", "a.info", "input.rs"][..],
        &["--coverage", "--lcov"],
        &["--coverage", "--lcov", "-", "input.rs"],
        &["--coverage", "--coverage", "input.rs"],
        &[
            "--coverage",
            "--lcov",
            "a.info",
            "--lcov",
            "b.info",
            "input.rs",
        ],
    ] {
        assert_eq!(example.json(args, 2)["error"]["kind"], "usage");
    }
    let report = example.json(&["--coverage", "--lcov", "input.rs", "input.rs"], 6);
    assert_eq!(report["lcov"]["status"], "not_written");
    assert!(report["lcov"]["reason"].is_string());
    if available() {
        assert_eq!(report["code_coverage"]["status"], "measured");
        assert!(
            report["lcov"]["reason"]
                .as_str()
                .unwrap()
                .contains("exists")
        );
    }
    assert_eq!(
        fs::read_to_string(example.path.join("input.rs")).unwrap(),
        SOURCE
    );
}

#[cfg(unix)]
fn with_rustc_probe(example: &Example, probe: &str, args: &[&str]) -> Output {
    use std::os::unix::fs::PermissionsExt;
    let compiler = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .unwrap();
    let root = String::from_utf8(compiler.stdout).unwrap();
    let bin = example.path.join("bin");
    fs::create_dir(&bin).unwrap();
    let shim = bin.join("rustc");
    let script = format!(
        "#!/bin/sh\n{probe}\nexec '{}/bin/rustc' \"$@\"\n",
        root.trim().replace('\'', "'\\''")
    );
    fs::write(&shim, script).unwrap();
    fs::set_permissions(&shim, fs::Permissions::from_mode(0o700)).unwrap();
    let path = env::var_os("PATH").unwrap();
    let dirs = std::iter::once(bin).chain(env::split_paths(&path));
    example
        .command()
        .env("PATH", env::join_paths(dirs).unwrap())
        .args(["--coverage", "--lcov", "none.info", "--json", "--verbose"])
        .args(args)
        .output()
        .unwrap()
}

#[cfg(unix)]
#[test]
fn a_stalled_coverage_build_cannot_turn_a_passing_test_into_a_timeout() {
    if !available() {
        return;
    }
    let example = Example::new(SOURCE);
    let baseline = example.json(&["--timeout", "20", "input.rs"], 6);
    let output = with_rustc_probe(
        &example,
        r#"for arg in "$@"; do if [ "$arg" = instrument-coverage ]; then sleep 21; exit 1; fi; done"#,
        &["--timeout", "20", "input.rs"],
    );
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(result["exit_code"], 6);
    assert!(result["error"].is_null());
    assert_eq!(
        result["targets"][0]["methods"],
        baseline["targets"][0]["methods"]
    );
    for row in [&result, &result["targets"][0]] {
        missing(&row["code_coverage"], "incomplete", "timed out");
    }
    let log = String::from_utf8(output.stderr).unwrap();
    assert_eq!(log.matches("[test-build]").count(), 1, "{log}");
    assert!(
        log.find("[test-build]").unwrap() < log.find("[coverage-build]").unwrap(),
        "{log}"
    );
    assert_eq!(result["lcov"]["status"], "not_written");
    assert!(!example.path.join("none.info").exists());
}

#[cfg(unix)]
#[test]
fn absent_llvm_tools_still_run_the_ordinary_program_and_give_install_advice() {
    // Change just the discovery response. Cargo and every compilation still
    // use the original toolchain. Nothing needs installing or uninstalling.
    let example = Example::new(SOURCE);
    let output = with_rustc_probe(
        &example,
        r#"if [ "$*" = '--print target-libdir' ]; then echo "$PWD/no-tools/lib"; exit 0; fi"#,
        &["input.rs"],
    );
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    for row in [&result, &result["targets"][0]] {
        missing(
            &row["code_coverage"],
            "unavailable",
            "rustup component add llvm-tools-preview",
        );
    }
    assert_eq!(result["targets"][0]["methods"][0]["inputs"], 255);
    assert!(!example.path.join("none.info").exists());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(stderr.contains("[test-build]"), "{stderr}");
    assert!(!stderr.contains("instrument-coverage"));
    assert!(!stderr.contains("rustup component add"));
}

#[cfg(unix)]
#[test]
fn incompatible_llvm_tools_cannot_supply_measurements() {
    if !available() {
        return;
    }
    let example = Example::new(SOURCE);
    let output = with_rustc_probe(
        &example,
        r#"if [ "$*" = '-vV' ] && [ -f coverage-libdir.log ]; then echo 'LLVM version: 0.0.0'; exit 0; fi"#,
        &["input.rs"],
    );
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    missing(&result["code_coverage"], "unavailable", "matching");
    assert!(!example.path.join("none.info").exists());
}

#[cfg(unix)]
#[test]
fn a_compiler_without_profiler_support_keeps_the_ordinary_result() {
    if !available() {
        return;
    }
    let example = Example::new(SOURCE);
    let output = with_rustc_probe(
        &example,
        "for arg in \"$@\"; do if [ \"$arg\" = instrument-coverage ]; then exit 1; fi; done",
        &["input.rs"],
    );
    assert_eq!(output.status.code(), Some(6), "{output:?}");
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    missing(
        &result["code_coverage"],
        "unavailable",
        "coverage build failed",
    );
    assert_eq!(result["targets"][0]["methods"][0]["inputs"], 255);
    assert!(result["error"].is_null());
    assert!(!example.path.join("none.info").exists());
    let stderr = String::from_utf8(output.stderr).unwrap();
    assert!(
        stderr.find("[test-build]").unwrap() < stderr.find("[coverage-build]").unwrap(),
        "{stderr}"
    );
}

#[test]
fn sampling_reaches_the_same_generated_inputs_and_keeps_private_profiles_separate() {
    if !available() {
        return;
    }
    let example = Example::new(
        r"
#[hax_lib::requires(x >= 0)]
pub fn combine(x: i32, y: i32) -> i32 {
    if x == 42 { y } else { x.wrapping_add(y) }
}
",
    );
    let run = |dir: &str, flags: &[&str]| {
        let outside = example.path.join("outside.profraw");
        let output = example
            .command()
            .env("LLVM_PROFILE_FILE", &outside)
            .args(["--json", "--cases", "31", "--keep", dir, "input.rs"])
            .args(flags)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(6), "{output:?}");
        assert!(!outside.exists());
        let report: Value = serde_json::from_slice(&output.stdout).unwrap();
        let path = example.path.join(dir);
        let events = fs::read_to_string(path.join("events.jsonl")).unwrap();
        assert!(events.contains("\"event\":\"case\""));
        assert!(path.join("test.log").is_file());
        let measured = path.join("coverage-events.jsonl");
        if flags.is_empty() {
            assert!(!measured.exists());
            assert!(!path.join("coverage-test.log").exists());
        } else {
            assert_eq!(fs::read_to_string(measured).unwrap(), events);
            assert!(path.join("coverage-test.log").is_file());
        }
        assert!(!report.to_string().contains(path.to_str().unwrap()));
        (report, events)
    };
    let (baseline, original) = run("plain", &[]);
    let (report, generated) = run("profiled", &["--coverage"]);
    let (again, repeat) = run("again", &["--coverage"]);
    assert_eq!(generated, original);
    assert_eq!(generated, repeat);
    assert_eq!(report, again);
    let test = &report["targets"][0];
    assert_eq!(test["methods"], baseline["targets"][0]["methods"]);
    assert_eq!(test["methods"][0]["exhaustive"], false);
    assert_eq!(test["code_coverage"]["status"], "measured");
    assert!(!example.path.join("plain/direct/coverage").exists());
    assert!(!example.path.join("plain/coverage-libdir.log").exists());
    assert!(example.path.join("profiled/coverage-libdir.log").is_file());
    assert!(
        example
            .path
            .join("profiled/direct/coverage/0/0.profraw")
            .is_file()
    );
}

#[test]
fn different_accepted_inputs_or_a_new_failure_invalidate_only_the_measurement() {
    if !available() {
        return;
    }
    // The two enumerations both accept 255 values, but reject different
    // inputs. The other targets fail only in the optional process.
    let example = Example::new(
        r#"
#[hax_lib::requires(if std::env::args().any(|a| a == "measure") { x != 0 } else { x != 127 })]
pub fn different(x: i8) -> i8 { x }
pub fn quit(x: i8) -> i8 {
    if std::env::args().any(|a| a == "measure") { std::process::exit(19); }
    x
}
pub fn fails(x: i8) -> i8 {
    if std::env::args().any(|a| a == "measure") { panic!("new failure"); }
    x
}
"#,
    );
    let baseline = example.json(&["input.rs"], 6);
    let result = example.json(
        &[
            "--coverage",
            "--lcov",
            "none.info",
            "--keep",
            "logs",
            "input.rs",
        ],
        6,
    );
    for (name, reason) in [
        ("different", "input events"),
        ("quit", "did not complete"),
        ("fails", "input events"),
    ] {
        let measured = target(&result, name);
        assert_eq!(measured["methods"], target(&baseline, name)["methods"]);
        assert_eq!(measured["status"], "tested");
        assert!(measured["failure"].is_null());
        missing(&measured["code_coverage"], "incomplete", reason);
    }
    assert_eq!(target(&result, "different")["methods"][0]["inputs"], 255);
    missing(&result["code_coverage"], "incomplete", "instrumented");
    assert!(result["error"].is_null());
    assert_eq!(result["lcov"]["status"], "not_written");
    assert!(!example.path.join("none.info").exists());
    // The last optional run ended at its first failure without shrinking.
    let events = fs::read_to_string(example.path.join("logs/coverage-events.jsonl")).unwrap();
    assert_eq!(events.lines().count(), 1, "{events}");
    assert!(events.contains("\"event\":\"case\""));
}

#[test]
fn inserted_call_guards_and_rejected_input_never_supply_source_positions() {
    let example =
        Example::new("fn half(n:u8) -> u8 { n / 2 }\npub fn value(x:u8) -> u8 { half(x) }");
    let report = example.json(
        &[
            "--coverage",
            "--pbt",
            "--check-calls",
            "--function",
            "value",
            "input.rs",
        ],
        6,
    );
    missing(&report["code_coverage"], "not_run", "--check-calls");
    assert_eq!(report["targets"][0]["calls"][0]["visits"], 256);
    for file in ["absent.rs", "syntax.rs"] {
        fs::write(example.path.join("syntax.rs"), "fn broken(").unwrap();
        let rejected = example.json(&["--coverage", "--lcov", "none.info", file], 2);
        missing(&rejected["code_coverage"], "not_run", "rejected");
        assert_eq!(rejected["lcov"]["status"], "not_written");
        assert!(!example.path.join("none.info").exists());
    }
}

#[test]
fn overlapping_and_cancelled_calls_merge_three_native_explorations() {
    if !available() {
        return;
    }
    let example = Example::new(
        r"use tokio::sync::Mutex;
#[cfg_attr(any(), verificable::cancel_invariant(*seen.try_lock().unwrap() >= old(*seen.try_lock().unwrap())))]
pub async fn count(seen: &Mutex<u32>) {
    let mut seen = seen.lock().await;
    *seen = seen.saturating_add(1);
}
",
    );
    let result = example.json(
        &[
            "--coverage",
            "--cases",
            "24",
            "--keep",
            "profiled",
            "input.rs",
        ],
        6,
    );
    let coverage = &result["targets"][0]["code_coverage"];
    assert_eq!(coverage["status"], "measured", "{result}");
    assert_eq!(
        coverage["methods"],
        json!(["pbt", "schedules", "cancellation"])
    );
    assert_eq!(coverage["uncovered"], json!([]));
    let dir = example.path.join("profiled/shuttle/coverage/0");
    for i in 0..3 {
        assert!(dir.join(format!("{i}.profraw")).is_file());
    }
    assert!(dir.join("merged.profdata").is_file());
}

#[test]
fn a_non_send_future_without_waits_counts_only_its_pbt_profile() {
    if !available() {
        return;
    }
    let example = Example::new(
        r"use std::cell::RefCell;
#[hax_lib::ensures(|r| r == item)]
pub async fn alone(log: &RefCell<Vec<u8>>, item: u8) -> u8 {
    log.borrow_mut().push(item);
    *log.borrow().last().unwrap()
}
",
    );
    let result = example.json(
        &[
            "--coverage",
            "--cases",
            "24",
            "--lcov",
            "alone.info",
            "input.rs",
        ],
        6,
    );
    let alone = target(&result, "alone");
    assert_eq!(alone["methods"][0]["inputs"], 24);
    assert_eq!(alone["methods"][1]["status"], "not_applicable");
    assert_eq!(alone["methods"][2]["status"], "not_applicable");
    let coverage = &alone["code_coverage"];
    assert_eq!(coverage["status"], "measured", "{result}");
    assert_eq!(coverage["methods"], json!(["pbt"]));
    assert_eq!(coverage["uncovered"], json!([]));
    let trace = fs::read_to_string(example.path.join("alone.info")).unwrap();
    assert!(trace.contains("DA:4,24\n"), "{trace}");
}
