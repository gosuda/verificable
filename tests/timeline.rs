//! Exercise the installed CLI boundary in an empty directory. These tests do
//! not start Cargo, load a project, or put a real token on the command line.
use serde_json::{Value, json};
use std::{
    fs,
    io::Write,
    process::{Command, Output, Stdio},
};
use verificable::testing::{
    fault::{Action, Error, Plan},
    schedule::Decision,
};

fn cli() -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.args(["verificable", "timeline"]).env("PATH", "");
    cmd
}

fn stdin(args: &[&str], bytes: &[u8]) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let mut child = cli()
        .args(args)
        .arg("-")
        .current_dir(dir.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let _ = child.stdin.take().unwrap().write_all(bytes);
    let output = child.wait_with_output().unwrap();
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
    output
}

fn render(value: &Value, args: &[&str]) -> String {
    let output = stdin(args, &serde_json::to_vec(value).unwrap());
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    String::from_utf8(output.stdout).unwrap()
}

fn rejected(output: Output) {
    assert_eq!(output.status.code(), Some(2));
    assert!(output.stdout.is_empty());
    assert!(!String::from_utf8_lossy(&output.stderr).contains("PRIVATE"));
}

fn in_order(text: &str, parts: &[&str]) {
    let mut rest = text;
    for part in parts {
        rest = rest
            .split_once(part)
            .unwrap_or_else(|| panic!("missing {part:?} in {rest}"))
            .1;
    }
}

#[test]
fn successful_retry_keeps_call_order_without_claiming_a_schedule_or_test_result() {
    let point = "refund.save <PRIVATE>";
    let plan = Plan::new().on(point, 1, Action::LoseResponse);
    let mut injector = plan.injector().unwrap();
    let mut paid = None;
    let mut save = || Ok::<_, ()>(*paid.get_or_insert(100));
    assert_eq!(injector.call(point, &mut save), Err(Error::ResponseLost));
    assert_eq!(injector.call(point, save), Ok(100));
    injector.finish().unwrap();
    assert_eq!(paid, Some(100));

    let mut calls = json!(injector.trace());
    for format in ["text", "html"] {
        let text = render(&calls, &["--format", format]);
        in_order(
            &text,
            &[
                "Call order only",
                "point 1, call 1",
                "ResponseLost",
                "point 1, call 2",
                "Returned",
            ],
        );
        assert!(!text.contains("PRIVATE") && !text.contains("passed"));
    }
    calls[1]["nth"] = json!(3);
    calls[1]["outcome"] = json!("Pending");
    in_order(&render(&calls, &[]), &["GAP", "Pending", "INCOMPLETE"]);
    calls[1]["nth"] = json!(1);
    rejected(stdin(&[], calls.to_string().as_bytes()));
}

#[test]
fn a_planned_loss_is_distinct_from_an_operation_error_or_missing_outcome() {
    let mut injector = Plan::new()
        .on("store", 1, Action::LoseResponse)
        .injector()
        .unwrap();
    let result = injector.call("store", || Err::<(), _>("PRIVATE error"));
    assert_eq!(result, Err(Error::Operation("PRIVATE error")));
    let text = render(&json!(injector.trace()), &[]);
    in_order(&text, &["planned LoseResponse", "OperationError"]);
    assert!(!text.contains("ResponseLost") && !text.contains("PRIVATE"));

    let mut item = duplicate();
    let bad = &mut item["dst"]["failure"];
    let states = bad["states"].as_str().unwrap();
    let (start, _) = states.split_once("Observed(\"fault event").unwrap();
    bad["states"] = json!(format!(
        "{start} … ] }}), (Some(0), State {{ now: Instant(0ns), events: [] }})]"
    ));
    bad["details_truncated"] = json!(true);
    let partial = render(&project(vec![item], "failed", 7), &[]);
    in_order(
        &partial,
        &[
            "planned LoseResponse",
            "Pending",
            "Fault start and outcome counts differ",
        ],
    );
    assert!(!partial.contains("ResponseLost"));
}

fn project(targets: Vec<Value>, status: &str, code: u8) -> Value {
    json!({
        "scope":"project", "status":status, "exit_code":code, "verified":false,
        "files":[{"path":"PRIVATE/lib.rs", "targets":[]},
            {"path":"tests/verificable_dst.rs", "targets":targets}]
    })
}

fn target(name: &str, engine: &str, status: &str, steps: usize) -> Value {
    let real = matches!(engine, "tokio" | "turmoil");
    let failed = status == "failed";
    let result = match status {
        "sampled" | "passed" => "tested",
        "failed" => "failed",
        _ => "incomplete",
    };
    let mut dst = json!({
        "protocol":1, "package":"app", "name":name, "engine":engine, "status":status,
        "inputs":1, "paths":usize::from(!real), "samples":0, "steps":steps,
        "failures":usize::from(failed), "interrupted":false, "interruption":null, "exhausted":false,
        "failure":null
    });
    if real || engine == "sim" {
        dst["schedule_controlled"] = json!(!real);
        dst["replay_mode"] = json!(if real {
            "input_only"
        } else {
            "controlled_path"
        });
        dst["replay_outcome"] = Value::Null;
    }
    if failed {
        dst["failure"] = json!({
            "input":{"value":"PRIVATE"}, "reason":"PRIVATE", "replay":"dst2-PRIVATE",
            "trace":null, "states":null, "reproduced":false
        });
    }
    json!({
        "name":name, "property":engine, "line":12, "status":result, "dst":dst,
        "failure":if failed {json!({"message":"PRIVATE", "input":{"case":"PRIVATE"}, "replay":"dst2-PRIVATE"})} else {Value::Null}
    })
}

const POLL: &str = "Decision { runnable: [Poll(Id(0))], chosen: Poll(Id(0)) }";

fn duplicate() -> Value {
    let mut item = target("duplicate", "sim", "failed", 3);
    let failure = &mut item["dst"]["failure"];
    failure["trace"] = json!(format!("[{POLL}, {POLL}, {POLL}]"));
    // Protocol 1 has two setup snapshots, then one per decision. The
    // injector adds separate observations at the start and end of a call.
    let state =
        |events: &str| format!("(Some(0), State {{ now: Instant(0ns), events: [{events}] }})");
    let event = |phase: &str, n: usize, action: &str, outcome: &str| {
        let value = format!(
            "fault {phase} Event {{ point: \"refund.save\", nth: {n}, operation: Call, action: {action}, outcome: {outcome} }}"
        );
        format!("Observed({value:?})")
    };
    let first = event("start", 1, "Some(LoseResponse)", "Pending");
    let lost = event("event", 1, "Some(LoseResponse)", "ResponseLost");
    let again = event("start", 2, "None", "Pending");
    let done = event("event", 2, "None", "Returned");
    let observation = "PRIVATE receipt=(7, 100) paid=200, \"x\", Wake(Id(999))";
    let states = [
        state(""),
        state(""),
        state(&format!("{first}, Yield(Id(0)), Wake(Id(0))")),
        state(&format!("{lost}, {again}")),
        state(&format!("{done}, Observed({observation:?})")),
    ];
    failure["states"] = json!(format!("[{}]", states.join(", ")));
    failure["reason"] = json!(r#"Root("PRIVATE duplicate refund")"#);
    item
}

#[test]
fn duplicate_refund_locates_the_first_failed_path_in_a_larger_search() {
    let mut item = duplicate();
    item["dst"]["steps"] = json!(19);
    item["dst"]["paths"] = json!(6);
    item["dst"]["failures"] = json!(2);
    let report = project(vec![item], "failed", 7);
    let text = render(&report, &[]);
    in_order(
        &text,
        &[
            "app::duplicate",
            "controlled_path",
            "step 1",
            "task 0 poll",
            "call 1",
            "Yield task 0",
            "step 2",
            "ResponseLost",
            "call 2",
            "step 3",
            "Returned",
            "Observed",
            "FAILURE",
            "Root task",
        ],
    );
    assert_eq!(text.matches("Choice").count(), 3);
    assert!(!text.contains("step 4"));
    for mode in ["text", "html"] {
        let rendered = render(&report, &["--format", mode]);
        for hidden in [
            "PRIVATE",
            "dst2-",
            "refund.save",
            "paid=200",
            "Wake task 999",
        ] {
            assert!(!rendered.contains(hidden));
        }
        assert_eq!(rendered, render(&report, &["--format", mode]));
    }
}

#[test]
fn multi_host_input_retries_cannot_supply_a_task_or_packet_trace() {
    let mut live = target("receipt", "turmoil", "failed", 0);
    live["dst"]["replay_outcome"] = json!("same_failure");
    live["dst"]["failure"]["reproduced"] = json!(true);
    let report = project(vec![live], "failed", 7);
    let text = render(&report, &[]);
    in_order(
        &text,
        &[
            "Turmoil hosts",
            "input_only",
            "same_failure",
            "No task schedule",
            "Turmoil simulation failed",
        ],
    );
    assert!(!text.contains("PRIVATE"));
    for (key, value) in [
        ("paths", json!(1)),
        ("schedule_controlled", json!(true)),
        ("replay_mode", json!("controlled_path")),
    ] {
        let mut wrong = report.clone();
        wrong["files"][1]["targets"][0]["dst"][key] = value;
        rejected(stdin(&[], &serde_json::to_vec(&wrong).unwrap()));
    }
}

#[test]
fn real_tokio_retries_never_show_a_simulated_schedule() {
    for (outcome, status, code) in [
        ("passed", "not_reproduced", 8),
        ("same_failure", "failed", 7),
        ("different_failure", "failed", 7),
    ] {
        let mut live = target("live", "tokio", status, 0);
        live["dst"]["replay_outcome"] = json!(outcome);
        if status == "failed" {
            live["dst"]["failure"]["reproduced"] = json!(outcome == "same_failure");
        }
        let report = project(
            vec![live],
            if code == 7 { "failed" } else { "incomplete" },
            code,
        );
        let text = render(&report, &[]);
        in_order(
            &text,
            &[
                "real Tokio",
                "input_only",
                status,
                "Input retry",
                outcome,
                "No schedule",
            ],
        );
        assert_eq!(text.contains("FAILURE"), code == 7);
        assert_eq!(text.contains("incomplete"), code == 8);
        assert!(!text.contains("step 1") && !text.contains("PRIVATE"));
    }
}

#[test]
fn multiple_packages_need_an_unambiguous_selector() {
    let mut same = target("duplicate", "sim", "passed", 3);
    same["dst"]["package"] = json!("second");
    let all = project(
        vec![duplicate(), same, target("live", "tokio", "sampled", 0)],
        "failed",
        7,
    );
    let text = render(&all, &[]);
    in_order(
        &text,
        &[
            "app::duplicate",
            "second::duplicate",
            "Only totals",
            "app::live",
        ],
    );
    let one = render(&all, &["--scenario", "second::duplicate"]);
    assert!(one.contains("tested") && one.contains("GAP"));
    assert!(!one.contains("app::") && !one.contains("ResponseLost"));
    let live = render(&all, &["--scenario", "live"]);
    assert!(!live.contains("duplicate"));
    for selector in ["duplicate", "PRIVATE-unknown"] {
        rejected(stdin(&["--scenario", selector], all.to_string().as_bytes()));
    }
}

#[test]
fn a_blocked_run_or_missing_receipt_is_never_a_pass() {
    let mut blocked = target("blocked", "sim", "interrupted", 4);
    blocked["dst"]["interrupted"] = json!(true);
    blocked["dst"]["interruption"] = json!("Blocked");
    let mut missing = target("unconfirmed", "model", "error", 0);
    missing.as_object_mut().unwrap().remove("dst");
    let text = render(&project(vec![blocked, missing], "incomplete", 8), &[]);
    in_order(
        &text,
        &[
            "interrupted",
            "Blocked",
            "GAP",
            "unconfirmed",
            "No scenario receipt",
        ],
    );
    assert!(!text.contains("tested") && !text.contains("step 1"));
}

#[test]
fn no_step_is_filled_in_across_a_gap_or_an_unaligned_observation() {
    let mut item = duplicate();
    let bad = &mut item["dst"]["failure"];
    bad["details_truncated"] = json!(true);
    bad["input_truncated"] = json!(true);
    bad["choices_truncated"] = json!(true);
    bad["replay_available"] = json!(false);
    bad["replay"] = Value::Null;
    bad["trace"] = json!(format!("[{POLL}, Decision {{ run … }}, {POLL}]"));
    let text = render(&project(vec![item], "failed", 7), &[]);
    in_order(
        &text,
        &[
            "Input truncated",
            "choices truncated",
            "details truncated",
            "token unavailable",
            "Failure step unavailable",
            "step 1",
            "Unpaired",
            "ResponseLost",
            "Returned",
            "FAILURE",
        ],
    );
    assert!(!text.contains("step 2"));
    let mut item = duplicate();
    item["dst"]["failure"]["states"] = json!("[]");
    let text = render(&project(vec![item], "failed", 7), &[]);
    assert!(text.contains("unaligned") && text.contains("step 3"));
    assert!(!text.contains("Observed"));
    let mut item = duplicate();
    item["dst"]["failure"]["trace"] = Value::Null;
    let text = render(&project(vec![item], "failed", 7), &[]);
    assert!(text.contains("Failure step unavailable"));
    assert!(!text.contains("step 1") && !text.contains("before the first choice"));
}

#[test]
fn an_empty_recorded_trace_can_locate_a_failure_in_model_preparation() {
    let mut item = target("setup", "model", "failed", 0);
    item["dst"]["failure"]["trace"] = json!("[]");
    item["dst"]["failure"]["states"] = json!("[false, true]");
    let text = render(&project(vec![item], "failed", 7), &[]);
    in_order(
        &text,
        &["Initial", "Prepared", "FAILURE", "During preparation"],
    );
    assert!(!text.contains("step 1"));
}

#[test]
fn choices_are_structural_and_do_not_split_inside_rust_strings() {
    use verificable::testing::network::{Action as Net, Choice, Direction, Fault, Message};
    let message = Message {
        direction: Direction::Response,
        from: 2,
        to: 1,
        id: 7777777,
        attempt: 2,
        payload: "PRIVATE }, Drop), Decision { runnable: [], chosen: \"fake\"",
    };
    let sent = |fault| Choice {
        at: 9,
        serial: 11,
        action: Net::Send(message, fault),
    };
    let trace = [Decision {
        runnable: vec![sent(Fault::Deliver(0)), sent(Fault::Drop)],
        chosen: sent(Fault::Drop),
    }];
    let mut item = target("loss", "model", "failed", 1);
    item["dst"]["failure"]["trace"] = json!(format!("{trace:?}"));
    item["dst"]["failure"]["states"] = json!(r#"["PRIVATE", "PRIVATE", "changed"]"#);
    let text = render(&project(vec![item], "failed", 7), &[]);
    in_order(
        &text,
        &[
            "snapshot 1",
            "snapshot 1",
            "step 1",
            "virtual tick 9",
            "Response from node 2 to node 1",
            "attempt 2",
            "Drop",
            "2 of 2",
            "snapshot 2",
            "FAILURE",
        ],
    );
    assert!(!text.contains("PRIVATE") && !text.contains("7777777") && !text.contains("fake"));
}

#[test]
fn threads_keep_the_post_run_property_check_separate_from_the_worker_site() {
    use verificable::testing::threads::{Input, Snapshot, Step};
    let chosen = Step { thread: 1, site: 3 };
    let path = [Decision {
        runnable: vec![Step { thread: 0, site: 1 }, chosen],
        chosen,
    }];
    let input = Input {
        initial: 7777777,
        amounts: vec![111111, 222222],
    };
    let before = Snapshot {
        value: input.initial,
        returns: vec![None, None],
    };
    let after = Snapshot {
        value: 123456,
        returns: vec![Some(true), Some(true)],
    };
    let mut item = target("threads", "threads", "failed", 1);
    item["dst"]["failure"]["trace"] = json!(format!("{path:?}"));
    item["dst"]["failure"]["states"] = json!(format!("{input:?} {:?} Complete", [before, after]));
    let text = render(&project(vec![item.clone()], "failed", 7), &[]);
    in_order(
        &text,
        &[
            "snapshot 1",
            "thread 1, site 3",
            "2 of 2",
            "snapshot 2",
            "Property check after step 1",
        ],
    );
    for number in ["7777777", "111111", "222222", "123456"] {
        assert!(!text.contains(number));
    }
    item["dst"]["failure"]["states"] = Value::Null;
    let missing = render(&project(vec![item], "failed", 7), &[]);
    assert!(missing.contains("Failure location unavailable"));
    assert!(!missing.contains("Property check") && !missing.contains("panicked"));
}

#[test]
fn terminal_and_standalone_html_escape_labels_and_render_the_same_file() {
    let label = "<script>alert('name')</script>&\"\n\u{1b}[31m\u{202e}x";
    let mut item = duplicate();
    item["name"] = json!(label);
    item["dst"]["name"] = json!(label);
    let report = project(vec![item], "failed", 7);
    let text = render(&report, &[]);
    assert!(text.contains("\\n") && !text.contains(['\u{1b}', '\u{202e}']));
    let html = render(&report, &["--format", "html"]);
    assert!(html.starts_with("<!doctype html>") && html.ends_with("</html>\n"));
    for present in [
        "&lt;script&gt;",
        "&amp;",
        "&quot;",
        "&#39;",
        "default-src 'none'",
        "ResponseLost",
    ] {
        assert!(html.contains(present));
    }
    for absent in ["<script", "\u{1b}", "\u{202e}", "PRIVATE", "src=", "href="] {
        assert!(!html.contains(absent));
    }
    let dir = tempfile::tempdir().unwrap();
    let source = dir.path().join("--report");
    let bytes = serde_json::to_vec(&report).unwrap();
    fs::write(&source, &bytes).unwrap();
    let out = cli()
        .current_dir(dir.path())
        .args(["--format", "html", "--", "--report"])
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, html.as_bytes());
    assert_eq!(fs::read(source).unwrap(), bytes);
}

#[test]
fn long_or_token_like_scenario_labels_do_not_hide_a_failure_or_leak_the_token() {
    let mut item = duplicate();
    let name = "테스트".repeat(60);
    item["name"] = json!(name);
    item["dst"]["name"] = json!(name);
    item["dst"]["package"] = json!("dst1-PRIVATE");
    let text = render(&project(vec![item], "failed", 7), &["--scenario", &name]);
    in_order(&text, &["[hidden]", "[label truncated]", "FAILURE"]);
    assert!(!text.contains("PRIVATE"));
}

#[test]
fn conflicting_summaries_cannot_turn_a_failure_into_a_pass() {
    let mut tested = target("retry", "sim", "passed", 3);
    let pass = project(vec![tested.clone()], "tested", 6);
    assert!(render(&pass, &[]).contains("tested (passed)"));
    tested["failure"] = json!({"message":"PRIVATE"});
    for bad in [
        project(vec![tested], "tested", 6),
        project(vec![duplicate()], "tested", 6),
    ] {
        rejected(stdin(&[], bad.to_string().as_bytes()));
    }
}

#[test]
fn malformed_or_contradictory_evidence_has_no_partial_output() {
    for bytes in [
        "",
        "PRIVATE",
        "{}",
        "[]",
        "[{}]",
        "{\"scope\":\"project\",\"files\":[PRIVATE",
    ] {
        rejected(stdin(&["--format", "html"], bytes.as_bytes()));
    }
    let original = project(
        vec![duplicate(), target("live", "tokio", "failed", 0)],
        "failed",
        7,
    );
    for (field, value) in [
        ("protocol", json!(2)),
        ("name", json!("PRIVATE")),
        ("schedule_controlled", json!(true)),
        ("replay_mode", json!("controlled_path")),
        ("replay_outcome", json!("same_failure")),
        ("paths", json!(1)),
        ("steps", json!(1)),
        ("failures", json!(0)),
        ("status", json!("sampled")),
        ("failure", json!({"reproduced":false, "trace":"PRIVATE"})),
    ] {
        let mut changed = original.clone();
        changed["files"][1]["targets"][1]["dst"][field] = value;
        rejected(stdin(&[], changed.to_string().as_bytes()));
    }
}

#[test]
fn help_documents_private_workflow_and_rejects_extra_arguments() {
    let output = cli().arg("--help").output().unwrap();
    assert!(output.status.success());
    let help = String::from_utf8(output.stdout).unwrap();
    in_order(
        &help,
        &[
            "test --json > results.json",
            "timeline results.json",
            "--format html",
            "input",
        ],
    );
    for args in [
        &["--format", "PRIVATE"][..],
        &["--scenario", "a", "--scenario", "b"],
        &["--format", "html", "--format", "text"],
        &["--PRIVATE"],
        &["PRIVATE.json"],
    ] {
        rejected(stdin(args, b""));
    }
}

#[cfg(feature = "tokio")]
#[test]
fn reads_current_sim_runtime_snapshots_with_branch_timer_and_partial_write() {
    use verificable::testing::{cases::Cases, sim};

    let report = Cases::fixed([()]).check(
        "fixture",
        |_| {
            sim::Runtime::new(async {
                let branch = sim::choose(2).await;
                sim::time::sleep(std::time::Duration::from_micros(10)).await;
                let mut faults = Plan::new()
                    .on("PRIVATE", 1, Action::PartialWrite(1))
                    .sim_injector()
                    .unwrap();
                assert_eq!(faults.write("PRIVATE", &mut Vec::new(), b"12").unwrap(), 1);
                faults.finish().unwrap();
                if branch == 1 {
                    Err("PRIVATE".into())
                } else {
                    Ok(())
                }
            })
        },
        |rt| (Some(0_u64), rt.state()),
    );
    let bad = report.first_failure.unwrap();
    let mut item = target("simulated", "sim", "failed", report.steps);
    item["dst"]["paths"] = json!(report.paths);
    item["dst"]["failure"]["trace"] = json!(format!("{:?}", bad.trace()));
    item["dst"]["failure"]["states"] = json!(format!("{:?}", bad.states()));
    item["dst"]["failure"]["reason"] = json!(format!("{:?}", bad.kind()));
    let text = render(&project(vec![item], "failed", 7), &[]);
    in_order(
        &text,
        &[
            "Registered choice",
            "first branch 1",
            "Created timer",
            "Registered timer",
            "Virtual time 10µs",
            "PartialWrite",
            "Written",
            "FAILURE",
        ],
    );
    assert!(!text.contains("PRIVATE") && !text.contains("GAP"));
}

#[test]
fn input_is_bounded_and_an_unknown_or_missing_choice_never_becomes_a_decision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge");
    fs::File::create(&path)
        .unwrap()
        .set_len(16 * 1024 * 1024 + 1)
        .unwrap();
    rejected(cli().arg(path).output().unwrap());
    let mut item = target("unclear", "model", "failed", 1);
    for trace in [
        "[Decision { runnable: [1, 2], chosen: 3 }]",
        "[Decision { runnable: [1, 1], chosen: 1 }]",
        "[Decision { runnable: [1, 2], chosen: 1",
    ] {
        item["dst"]["failure"]["trace"] = json!(trace);
        let text = render(&project(vec![item.clone()], "failed", 7), &[]);
        assert!(!text.contains("step 1"));
        assert!(text.contains("GAP") && text.contains("Failure location unavailable"));
    }
}
