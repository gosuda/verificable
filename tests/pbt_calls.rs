//! A caller can return the right value even when it breaks a helper's contract.
use serde_json::{Value, json};
use std::{fs, process::Command};
use verificable::{
    Workspace,
    testing::{Edition, Kind, Status, Tester},
};

const BASE: &str = "// 단계별 요청 구간
#[hax_lib::requires(x < 20)]
#[hax_lib::ensures(|r| r == x)]
fn keep(x: u8) -> u8 { x }

#[hax_lib::ensures(|r| r == n)]
pub fn route(n: u8) -> u8 {
    if n >= 12 && n < 20 { keep(n) }
    else if n < 12 { keep(n) }
    else { n }
}
";

struct File(Workspace);

impl File {
    fn new() -> Self {
        Self(Workspace::create(None).unwrap())
    }

    fn cli(&self) -> Command {
        let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
        command
            .current_dir(self.0.dir())
            .env("VERIFICABLE_INCREMENTAL_DIR", self.0.dir().join("results"))
            .args(["verificable", "test"]);
        command
    }

    fn run(&self, args: &[&str], code: i32) -> Value {
        let output = self.cli().arg("--json").args(args).output().unwrap();
        assert_eq!(output.status.code(), Some(code), "{args:?} {output:?}");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["exit_code"], code);
        assert_eq!(v["verified"], false);
        assert_eq!(v["file_verified"], false);
        v
    }

    fn check(&self, source: &str, name: &str, args: &[&str], code: i32) -> Value {
        let path = self.0.dir().join("input.rs");
        fs::write(&path, source).unwrap();
        let mut flags = vec![
            "--incremental",
            "--pbt",
            "--check-calls",
            "--function",
            name,
        ];
        flags.extend(args);
        flags.push("input.rs");
        let v = self.run(&flags, code);
        assert_eq!(fs::read_to_string(path).unwrap(), source);
        assert_eq!(v["check_calls"], true);
        assert_eq!(v["incremental"]["bypassed"], 1);
        assert_eq!(v["incremental"]["reused"], 0);
        assert_eq!(v["incremental"]["stored"], 0);
        assert_eq!(v["targets"].as_array().unwrap().len(), 1);
        v["targets"][0].clone()
    }
}

#[test]
fn guards_are_checked_only_at_reached_sites_and_entry_remains_a_filter() {
    let file = File::new();
    let route = file.check(BASE, "route", &[], 6);
    let run = &route["methods"][0];
    assert_eq!(run["inputs"], 256);
    assert_eq!(run["exhaustive"], true);
    assert_eq!(run["filtered"], 0);
    let calls = route["calls"].as_array().unwrap();
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["visits"], 8);
    assert_eq!(calls[1]["visits"], 12);

    let replay = ["--replay", "v1-14"];
    let route = file.check(BASE, "route", &replay, 8);
    assert_eq!(route["methods"][0]["inputs"], 1);
    assert_eq!(route["methods"][0]["exhaustive"], false);
    assert_eq!(route["calls"][0]["visits"], 0);
    assert_eq!(route["calls"][1]["visits"], 0);
    let keep = file.check(BASE, "keep", &replay, 8);
    assert_eq!(keep["methods"][0]["inputs"], 0);
    assert_eq!(keep["methods"][0]["filtered"], 1);
    assert_eq!(keep["calls"], json!([]));
    assert!(keep["failure"].is_null());
}

#[test]
fn a_cached_ordinary_pass_cannot_hide_a_changed_guard_or_a_different_site() {
    let file = File::new();
    for (source, n, start, visits) in [
        (BASE.replace("n < 20", "n < 21"), "20", 203, [9, 12]),
        (BASE.replace("n < 12", "n < 21"), "20", 234, [8, 13]),
        (BASE.replace("x < 20", "x < 19"), "19", 203, [8, 12]),
    ] {
        fs::write(file.0.dir().join("input.rs"), &source).unwrap();
        let args = ["--incremental", "--pbt", "--function", "route", "input.rs"];
        let ordinary = file.run(&args, 6);
        assert!(ordinary.get("check_calls").is_none());
        assert!(ordinary["targets"][0].get("calls").is_none());
        assert_eq!(ordinary["targets"][0]["methods"][0]["inputs"], 256);
        assert_eq!(file.run(&args, 6)["incremental"]["reused"], 1);

        let route = file.check(&source, "route", &[], 7);
        for (i, count) in visits.into_iter().enumerate() {
            assert_eq!(route["calls"][i]["visits"], count);
        }
        let failure = &route["failure"];
        assert_eq!(failure["kind"], "call_requires_violated");
        assert_eq!(failure["input"], json!({"n": n}));
        assert_eq!(failure["reproduced"], true);
        assert!(failure["result"].is_null());
        let call = &failure["call"];
        assert_eq!(call["caller"], "route");
        assert_eq!(call["callee"], "keep");
        assert_eq!(call["start"], start);
        assert_eq!(call["end"], start + 7);
        assert_eq!(call["requires"], json!({"start":27, "end":55}));
        assert_eq!(call["arguments"], json!({"x": n}));
        let token = failure["replay"].as_str().unwrap();
        assert_eq!(token, if n == "20" { "v1-14" } else { "v1-13" });
        let replay = file.check(&source, "route", &["--replay", token], 7);
        assert_eq!(replay["methods"][0]["inputs"], 1);
        assert_eq!(replay["failure"]["kind"], failure["kind"]);
        assert_eq!(replay["failure"]["call"], *call);
        assert_eq!(replay["failure"]["reproduced"], true);
    }
}

#[test]
fn entry_helper_body_and_result_failures_have_separate_evidence() {
    let file = File::new();
    let result = BASE.replace("else { n }", "else if n == 20 { 0 } else { n }");
    let route = file.check(&result, "route", &[], 7);
    assert_eq!(route["failure"]["kind"], "ensures_violated");
    assert_eq!(route["failure"]["input"], json!({"n":"20"}));
    assert_eq!(route["failure"]["result"], "0");
    assert!(route["failure"].get("call").is_none());

    let divide = BASE
        .replace("x < 20", "x != 0")
        .replace("{ x }", "{ 1 / x }");
    let zero = ["--replay", "v1-00"];
    let guard = file.check(&divide, "route", &zero, 7);
    assert_eq!(guard["failure"]["kind"], "call_requires_violated");
    let impossible = file.check(&divide.replace("x != 0", "false"), "route", &zero, 7);
    assert_eq!(impossible["failure"]["kind"], "call_requires_violated");
    assert_eq!(impossible["methods"][0]["filtered"], 0);
    let body = file.check(&divide.replace("x != 0", "true"), "route", &zero, 7);
    assert_eq!(body["failure"]["kind"], "function_panicked");
    assert!(body["failure"].get("call").is_none());
    let partial = divide.replace("x != 0", "1 / x == 1");
    let helper = file.check(&partial, "route", &zero, 7);
    assert_eq!(helper["failure"]["kind"], "call_requires_panicked");
    let message = helper["failure"]["message"].as_str().unwrap();
    assert!(
        message.contains("divide by zero") && !message.contains("line 4"),
        "{message}"
    );
    assert_eq!(helper["failure"]["call"]["arguments"], json!({"x":"0"}));
    assert_eq!(helper["failure"]["reproduced"], true);
    assert_eq!(helper["methods"][0]["inputs"], 1);
    let entry = file.check(&partial, "keep", &zero, 7);
    assert_eq!(entry["failure"]["kind"], "requires_panicked");
    assert!(entry["failure"].get("call").is_none());
    assert_eq!(entry["methods"][0]["inputs"], 0);
}

#[test]
fn a_constant_arithmetic_fault_is_observed_only_if_evaluation_reaches_it() {
    let file = File::new();
    let source = BASE.replace("x < 20", "x < 20 || 1u8 / 0 == x");
    let route = file.check(&source, "route", &[], 6);
    assert_eq!(route["methods"][0]["inputs"], 256);
    let replay = ["--replay", "v1-14"];
    let reached = file.check(&source.replace("n < 20", "n < 21"), "route", &replay, 7);
    assert_eq!(reached["failure"]["kind"], "call_requires_panicked");
    assert_eq!(reached["failure"]["call"]["arguments"], json!({"x":"20"}));
    let entry = file.check(&source, "keep", &replay, 7);
    assert_eq!(entry["failure"]["kind"], "requires_panicked");
    let overflow = file.check(&BASE.replace("x < 20", "255u8 + 1 == x"), "route", &[], 7);
    assert_eq!(overflow["failure"]["kind"], "call_requires_panicked");
}

#[test]
fn a_partial_guard_on_a_skipped_branch_and_a_bad_helper_postcondition_do_not_run() {
    let src = r"#[hax_lib::requires(10 / x > 0)]
        #[hax_lib::ensures(|r| r != x)]
        fn gate(x:u8)->u8 { x }
        #[hax_lib::ensures(|r| r)]
        fn accept(n:u8)->bool { n == 0 || n > 10 || gate(n) == n }";
    let report = Tester::default().sample_with_calls(src, "accept").unwrap();
    assert_eq!(report.exit_code(), 6, "{report:?}");
    assert_eq!(report.targets[0].methods[0].inputs, 256);
    assert_eq!(report.calls[0].visits, 10);

    let tester = Tester {
        replay: Some("v1-01".into()),
        ..Tester::default()
    };
    let helper = tester.sample_with_calls(src, "gate").unwrap();
    assert_eq!(helper.exit_code(), 7, "{helper:?}");
    assert_eq!(
        helper.targets[0].failure.as_ref().unwrap().kind,
        Kind::EnsuresViolated
    );
    assert!(helper.call_failure.is_none());
}

#[test]
fn shrinking_a_transitive_failure_cannot_switch_to_a_different_site() {
    // Seed 3 starts at 10. Trying zero reaches a different call with the
    // same failure kind. One is the smallest failure of the original site.
    let source = r"#[hax_lib::requires(x < 1)]
        #[hax_lib::ensures(|r| r == x)]
        fn keep(x:u32)->u32 { x }
        #[hax_lib::ensures(|r| r == n)]
        fn choose(n:u32)->u32 { if n == 0 { keep(9) } else { keep(n) } }
        #[hax_lib::ensures(|r| r == n)]
        fn route(n:u32)->u32 { choose(n) }";
    let tester = Tester {
        seed: 3,
        ..Tester::default()
    };
    let report = tester.sample_with_calls(source, "route").unwrap();
    assert_eq!(report.exit_code(), 7, "{report:?}");
    let failure = report.targets[0].failure.as_ref().unwrap();
    assert!(failure.reproduced && failure.shrunk);
    assert_eq!(failure.replay, "v1-01");
    let rejected = report.call_failure.as_ref().unwrap();
    let site = &report.calls[rejected.site];
    assert_eq!(site.caller, "choose");
    assert_eq!(&source[site.range.clone()], "keep(n)");
    assert_eq!(rejected.arguments["x"], "1");
    assert_eq!(
        report.calls.iter().map(|s| s.visits).collect::<Vec<_>>(),
        [0, 1, 1]
    );
}

#[test]
fn short_circuit_nested_arguments_and_transitive_calls_keep_rust_evaluation_order() {
    let src = include_str!("../cases/call_expressions.rs");
    for (name, expected) in [
        ("accepts", vec![("accepts", "small", 11)]),
        (
            "twice",
            vec![
                ("twice", "cap", 256),
                ("twice", "small", 256),
                ("twice", "cap", 256),
                ("twice", "small", 256),
            ],
        ),
        (
            "combined",
            vec![
                ("relay", "small", 256),
                ("combined", "cap", 256),
                ("combined", "relay", 256),
                ("combined", "cap", 256),
                ("combined", "small", 256),
            ],
        ),
        ("relay", vec![("relay", "small", 11)]),
    ] {
        let report = Tester::default().sample_with_calls(src, name).unwrap();
        assert_eq!(report.exit_code(), 6, "{report:?}");
        let actual: Vec<_> = report
            .calls
            .iter()
            .map(|c| (c.caller.as_str(), c.callee.as_str(), c.visits))
            .collect();
        assert_eq!(actual, expected);
        assert!(report.targets[0].methods[0].exhaustive);
        if name == "relay" {
            assert_eq!(report.targets[0].methods[0].filtered, 245);
        }
    }
}

#[test]
fn a_failed_first_argument_stops_the_second_argument_and_the_outer_call() {
    let src = r"#[hax_lib::requires(x != 0)]
        #[hax_lib::ensures(|r| r == x)]
        fn first(x:u8)->u8 { 1 / x }
        #[hax_lib::ensures(|r| r == x)]
        fn second(x:u8)->u8 { 1 / x }
        #[hax_lib::ensures(|r| r == a)]
        fn pair(a:u8,b:u8)->u8 { a + b }
        #[hax_lib::ensures(|r| r == n)]
        fn route(n:u8)->u8 { pair(first(n),second(n)) }";
    let report = Tester::default().sample_with_calls(src, "route").unwrap();
    assert_eq!(report.exit_code(), 7, "{report:?}");
    assert_eq!(
        report.calls.iter().map(|c| c.visits).collect::<Vec<_>>(),
        [1, 0, 0]
    );
    assert_eq!(report.call_failure.as_ref().unwrap().site, 0);
    assert_eq!(
        report.targets[0].failure.as_ref().unwrap().kind,
        Kind::CallRequiresViolated
    );
}

#[test]
fn a_multibyte_bom_and_crlf_do_not_move_the_original_evidence() {
    let src = "\u{feff}// 🦀 이름\r\n\
        /// 전달\r\n#[hax_lib::requires(flag && value < 10)]\r\n\
        #[hax_lib::ensures(|r| r == value)]\r\n\
        fn keep(/* 값 */ value:u8, flag:bool)->u8 { value }\r\n\
        #[hax_lib::ensures(|r| r == n)]\r\n\
        fn route(n:u8)->u8 { keep /* 호출 */ ( /* 인자 */ n + 1, n != 0) }\r\n";
    let tester = Tester {
        edition: Edition::Rust2021,
        ..Tester::default()
    };
    let report = tester.sample_with_calls(src, "route").unwrap();
    assert_eq!(report.exit_code(), 7, "{report:?}");
    let call = &report.calls[0];
    assert_eq!(
        &src[call.range.clone()],
        "keep /* 호출 */ ( /* 인자 */ n + 1, n != 0)"
    );
    assert_eq!(
        &src[call.requires.clone().unwrap()],
        "#[hax_lib::requires(flag && value < 10)]"
    );
    assert_eq!(
        report.json()["targets"][0]["failure"]["call"]["arguments"],
        json!({"flag":"false","value":"1"})
    );
    let text = report.text("bad case.rs");
    assert!(!text.contains(".."), "{text}");
    assert!(text.contains("route -> keep"));
    assert!(text.contains("value=1"));
    assert!(text.contains("test --pbt --check-calls --edition 2021 --function route --replay v1-00 -- 'bad case.rs'"), "{text}");
}

#[test]
fn an_unresolved_or_unsupported_call_is_never_reported_as_tested() {
    for (source, problem) in [
        (BASE.replace("keep(n)", "self::keep(n)"), "direct"),
        (BASE.replace("keep(n)", "missing(n)"), "missing"),
        (
            BASE.replace("keep(n)", "{ let keep = n; keep(n) }"),
            "shadowed",
        ),
        (BASE.replace("{ x }", "{ route(x) }"), "recursion"),
        (
            BASE.replace("x < 20", "x < 256"),
            "unsupported precondition",
        ),
        (
            BASE.replace("x < 20", "x.is_power_of_two()"),
            "unsupported contract",
        ),
        (BASE.replace("x: u8", "x: &u8"), "unsupported"),
        (format!("use other::keep;\n{BASE}"), "ambiguous"),
        (format!("fn keep(x:u8)->u8 {{x}}\n{BASE}"), "duplicate"),
        (
            "fn route(n:u8)->u8 {n} fn r#route(n:u8)->u8 {n + 1}".into(),
            "duplicate",
        ),
        ("type u8 = u16; fn route(n:u8)->u8 {n}".into(), "shadows u8"),
    ] {
        let report = Tester::default()
            .sample_with_calls(&source, "route")
            .unwrap();
        assert_eq!(report.exit_code(), 2, "{source} {report:?}");
        let target = &report.targets[0];
        assert_eq!(target.status, Status::Unsupported);
        assert!(
            target.reason.as_ref().unwrap().contains(problem),
            "{source} {report:?}"
        );
        assert!(target.methods.is_empty());
    }
    let duplicate = format!("{BASE}\nfn route(n:u8)->u8 {{ n }}");
    assert!(
        Tester::default()
            .sample_with_calls(&duplicate, "route")
            .is_err()
    );
    for name in ["route::<u8>", "Type::route"] {
        let error = Tester::default().sample_with_calls(BASE, name).unwrap_err();
        assert!(error.to_string().contains("scalar free function"));
    }
    assert!(
        Tester {
            replay: Some("not-a-token".into()),
            ..Tester::default()
        }
        .sample_with_calls(BASE, "route")
        .is_err()
    );
    assert!(
        Tester {
            prove: true,
            ..Tester::default()
        }
        .sample_with_calls(BASE, "route")
        .is_err()
    );
}

#[test]
fn check_calls_requires_one_explicit_file_function_and_pbt() {
    let file = File::new();
    for args in [
        &["--check-calls", "--function", "route", "input.rs"][..],
        &["--check-calls", "--pbt", "--function", "route"],
        &["--pbt", "--check-calls", "input.rs"],
        &["--pbt", "--check-calls", "--function", "route", "-"],
        &[
            "--pbt",
            "--check-calls",
            "--function",
            "route",
            "input.rs",
            "--prove",
        ],
        &[
            "--pbt",
            "--check-calls",
            "--function",
            "route",
            "input.rs",
            "--check-calls",
        ],
        &[
            "--pbt",
            "--check-calls",
            "--function",
            "route",
            "input.rs",
            "other.rs",
        ],
        &[
            "--pbt",
            "--check-calls",
            "--function",
            "route",
            "--dst-replay",
            "token",
            "input.rs",
        ],
    ] {
        let v = file.run(args, 2);
        assert_eq!(v["error"]["kind"], "usage");
        assert!(
            v["error"]["message"]
                .as_str()
                .unwrap()
                .contains("--check-calls")
        );
    }
}
