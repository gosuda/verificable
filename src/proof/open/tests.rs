//! Exercise the exact message boundaries and locations separately from the
//! real hax and Lean runs in tests/calls.rs.
use super::*;
use crate::input::{self, calls};
use serde_json::json;

const SOURCE: &str = "
    #[hax_lib::requires(n < 11)]
    #[hax_lib::ensures(|r| r == n)]
    fn small(n: u8) -> u8 { n }
    #[hax_lib::ensures(|r| r == n)]
    fn relay(n: u8) -> u8 { small(n) }";
const TEMPLATE: &str = "@[spec]
theorem «relay».spec.proof (n : Std.U8) : relay.spec n := by sorry
@[spec]
theorem
  small.spec.proof (n : Std.U8) : small.spec n := by sorry";
const SATURATION: &str =
    "[vrml.ladder] scalar_saturate: 0 bounded foralls, 0 len pins, 0 occurring indices";

#[derive(Clone)]
struct Message {
    kind: &'static str,
    start: Position,
    end: Option<Position>,
    text: String,
}

fn fixture(dir: &Path) -> (Input<'static>, Vec<Message>) {
    let file = syn::parse_file(SOURCE).unwrap();
    let syn::Item::Fn(relay) = &file.items[1] else {
        unreachable!()
    };
    let edges = input::DirectCalls::from([("relay".into(), calls::sites(relay).unwrap())]);
    let input = input::parse_with_calls(SOURCE, edges).unwrap();
    let (script, _) = generate(&input.targets, TEMPLATE, &[], &input.direct_calls).unwrap();
    let extraction = dir.join("Subject/Extraction");
    fs::create_dir_all(&extraction).unwrap();
    fs::write(extraction.join("ProofObligations.lean"), TEMPLATE).unwrap();
    fs::write(dir.join("VerificableProof.lean"), &script.text).unwrap();

    // Use the emitted Lean here, independent of the generator's counters.
    let line = |head: &str| {
        script
            .text
            .lines()
            .position(|s| s.starts_with(head))
            .unwrap()
            + 1
    };
    let record = |head: &str, text: &str| Message {
        kind: "record",
        start: (line(head), 0),
        end: None,
        text: text.into(),
    };
    let tactic = line("  verificable_goals \"relay.calls\"");
    let using = tactic + 1;
    let end = Some((using, 16));
    let goal = |text: &str| Message {
        kind: "goal",
        start: (tactic, 2),
        end,
        text: text.into(),
    };
    let events = vec![
        record(
            "theorem small.spec.proof",
            "VERIFICABLE GOALS small 0\nVERIFICABLE CLOSED small hax_mvcgen 1 0 hax_mvcgen\n",
        ),
        record(
            "theorem «relay».spec.proof",
            "VERIFICABLE GOALS relay 0\nVERIFICABLE CLOSED relay hax_mvcgen 1 0 hax_mvcgen\n",
        ),
        goal("case vc1\n가 : U8\n⊢ True"),
        goal("case vc2\n⊢ False"),
        Message {
            kind: "error",
            start: (using, 10),
            end,
            text: format!(
                "VerificableProof.lean: error: vrml: no ladder rung closed the goal (tried [{}])",
                NATIVE_TACTICS.join(",\n ")
            ),
        },
        Message {
            kind: "trace",
            start: (using, 10),
            end,
            text: format!("[vrml.ladder] discharged by grind\n{SATURATION}"),
        },
        record(
            "theorem «relay».calls.proof",
            "VERIFICABLE GOALS relay.calls 2\n",
        ),
    ];
    (input, events)
}

fn log(events: &[Message]) -> String {
    let mut body = String::new();
    let mut locations = Vec::new();
    for m in events {
        writeln!(body, "{}", m.text).unwrap();
        locations.push(json!([m.kind, m.start, m.end, m.text.len()]));
    }
    format!("{body}{LOCATIONS}{}\n{VERDICT}", json!(locations))
}

fn unattributed(error: Error) {
    assert!(matches!(error, Error::OpenGoals { .. }));
    assert_eq!(error.open_obligations(), None, "{error}");
}

fn relay_spec_tactic(dir: &Path) -> usize {
    fs::read_to_string(dir.join("VerificableProof.lean"))
        .unwrap()
        .lines()
        .position(|s| s == "  verificable_goals \"relay\" => hax_mvcgen")
        .unwrap()
        + 1
}

#[test]
fn every_message_must_match_its_generated_source_range_once() {
    let dir = tempfile::tempdir().unwrap();
    let (input, events) = fixture(dir.path());
    let run = |rows: &[Message]| open_goals(dir.path(), &input, &[], log(rows));
    let expected = Some(vec![("relay".to_owned(), "calls".to_owned())]);
    assert_eq!(run(&events).open_obligations(), expected);
    let mut reversed = events.clone();
    reversed.reverse();
    assert_eq!(run(&reversed).open_obligations(), expected);
    for (i, message) in events.iter().enumerate() {
        let mut rows = events.clone();
        rows.remove(i);
        unattributed(run(&rows));
        rows.push(message.clone());
        rows.push(message.clone());
        unattributed(run(&rows));
        let mut rows = events.clone();
        rows[i].start.0 += 1;
        unattributed(run(&rows));
        rows[i].start = (message.start.0, message.start.1 + 1);
        unattributed(run(&rows));
        rows[i].start = message.start;
        rows[i].end = message
            .end
            .map_or(Some(message.start), |(l, c)| Some((l, c - 1)));
        unattributed(run(&rows));
    }
    for (start, stop) in [
        ((1, 0), Some((1, 4))),
        ((1, 10), None),
        ((usize::MAX, 10), None),
    ] {
        let mut shifted = events.clone();
        shifted[4].start = start;
        shifted[4].end = stop;
        unattributed(run(&shifted));
    }
    // Even an exact "vrml" range for a different planned theorem cannot
    // account for the error. Its own record says it was closed.
    let other = relay_spec_tactic(dir.path()) + 1;
    let mut shifted = events;
    shifted[4].start = (other, 10);
    shifted[4].end = Some((other, 16));
    unattributed(run(&shifted));
}

#[test]
fn repeated_failures_and_multiple_obligations_follow_the_plan_order() {
    let dir = tempfile::tempdir().unwrap();
    let (input, mut events) = fixture(dir.path());
    let run = |rows: &[Message]| open_goals(dir.path(), &input, &[], log(rows));
    // This spec and its domain theorem have the same two printed goals.
    // Both fail in the spec, just one in the domain theorem.
    let mut residuals = events[2..6].to_vec();
    let offset = residuals[0].start.0 - relay_spec_tactic(dir.path());
    for m in &mut residuals {
        m.start.0 -= offset;
        m.end.as_mut().unwrap().0 -= offset;
    }
    residuals[3].text = format!("{SATURATION}\n{SATURATION}");
    residuals.push(residuals[2].clone());
    events[1].text = "VERIFICABLE GOALS relay 2\n".into();
    events.extend(residuals);
    events.reverse();
    assert_eq!(
        run(&events).open_obligations(),
        Some(vec![
            ("relay".into(), "spec".into()),
            ("relay".into(), "calls".into()),
        ])
    );
    // One missing error makes even the other attribution unsafe.
    unattributed(run(&events[1..]));
}

#[test]
fn withholding_attribution_does_not_change_the_verdict() {
    let dir = tempfile::tempdir().unwrap();
    let (input, events) = fixture(dir.path());
    let run = |text| open_goals(dir.path(), &input, &[], text);
    for (i, changed) in [
        (0, "VERIFICABLE GOALS small 0\n"),
        (
            1,
            "VERIFICABLE GOALS other 0\nVERIFICABLE CLOSED other hax_mvcgen 1 0 hax_mvcgen\n",
        ),
        (5, "[vrml.ladder] discharged by smt"),
        (
            5,
            "[vrml.ladder] discharged by grind\n[vrml.ladder] discharged by omega",
        ),
        (6, "VERIFICABLE GOALS relay 2\n"),
        (6, "VERIFICABLE GOALS relay.calls 0\n"),
        (
            6,
            "VERIFICABLE GOALS relay.calls 2\nVERIFICABLE CLOSED relay.calls hax_mvcgen 1 2 vrml\n",
        ),
        (
            6,
            "VERIFICABLE GOALS relay.calls 2\nVERIFICABLE GOALS unplanned 1\n",
        ),
    ] {
        let mut rows = events.clone();
        rows[i].text = changed.into();
        unattributed(run(log(&rows)));
    }
    let valid = log(&events);
    let mut closed = events.clone();
    closed[6]
        .text
        .push_str("VERIFICABLE CLOSED relay.calls hax_mvcgen 1 2 vrml\n");
    closed[5].text = "[vrml.ladder] discharged by grind\n[vrml.ladder] discharged by omega".into();
    closed.remove(4);
    unattributed(run(log(&closed)));
    for bad in [
        VERDICT.into(),
        format!("VERIFICABLE GOALS relay.calls 1\n{VERDICT}"),
        valid.replace(LOCATIONS, ""),
        valid.replace(LOCATIONS, &format!("{LOCATIONS}[]\n{LOCATIONS}")),
        valid.replace(LOCATIONS, &format!("{LOCATIONS}null")),
        valid.replace("가", "x"),
        valid.replace("가", "🦀"),
        format!("extra bytes\n{valid}"),
    ] {
        unattributed(run(bad));
    }
    let path = dir.path().join("VerificableProof.lean");
    let script = fs::read_to_string(&path).unwrap();
    fs::write(&path, script.replace("relay.calls", "small.calls")).unwrap();
    unattributed(run(valid.clone()));
    fs::remove_file(path).unwrap();
    unattributed(run(valid));
}

#[test]
fn only_the_checked_summary_can_supply_names() {
    let dir = tempfile::tempdir().unwrap();
    let (input, mut events) = fixture(dir.path());
    // Lines inside a goal remain part of that goal, not an extra declaration.
    events[2].text.push_str("\nVERIFICABLE GOALS invented 1");
    let original = log(&events);
    let error = open_goals(dir.path(), &input, &[], original.clone());
    assert_eq!(
        error.open_obligations(),
        Some(vec![("relay".into(), "calls".into())])
    );
    let Error::OpenGoals { diagnostic } = error else {
        unreachable!()
    };
    for changed in [
        original,
        diagnostic.replace("relay", "invented"),
        diagnostic.replace("calls", "spec"),
        diagnostic.replace("⊢ False", "⊢ True"),
        diagnostic.lines().next().unwrap().to_owned(),
        format!("{SUMMARY}0000000000000000 [[\"bad\",\"spec\"]]\n{VERDICT}"),
    ] {
        unattributed(Error::OpenGoals {
            diagnostic: changed,
        });
    }
    assert_eq!(Error::Timeout("messages").open_obligations(), None);
    assert_eq!(Error::Evidence(diagnostic).open_obligations(), None);
}

#[test]
#[ignore = "runs the pinned Lean JSON classifier"]
fn lean_separates_an_exhausted_stream_from_its_optional_attribution() {
    let dir = tempfile::tempdir().unwrap();
    let (input, events) = fixture(dir.path());
    fs::write(
        dir.path().join("Diagnostics.lean"),
        include_str!("../../../lean/Diagnostics.lean"),
    )
    .unwrap();
    let position = |(line, column): Position| json!({"line":line, "column":column});
    let messages = events
        .iter()
        .map(|m| {
            let error = m.kind == "error";
            json!({
                "fileName": "VerificableProof.lean",
                "severity": if error { "error" } else { "information" },
                "kind": if m.kind == "trace" { "trace" } else { "[anonymous]" },
                "isSilent": false, "pos": position(m.start), "endPos": m.end.map(position),
                "data": m.text.trim_start_matches("VerificableProof.lean: error: "),
            })
        })
        .collect::<Vec<_>>();
    let run = |rows: &[serde_json::Value]| {
        let text = rows
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n");
        fs::write(dir.path().join("messages.log"), text).unwrap();
        let output = std::process::Command::new("lean")
            .current_dir(dir.path())
            .args(["--run", "Diagnostics.lean", "messages.log"])
            .args(NATIVE_TACTICS)
            .output()
            .unwrap();
        assert!(output.status.success(), "{output:?}");
        String::from_utf8(output.stdout).unwrap()
    };
    let decoded = run(&messages);
    assert_eq!(decoded, log(&events));
    let error = open_goals(dir.path(), &input, &[], decoded);
    assert_eq!(
        error.open_obligations(),
        Some(vec![("relay".into(), "calls".into())])
    );

    let mut reordered = messages.clone();
    let mut ladder = NATIVE_TACTICS.to_vec();
    ladder.retain(|name| *name != "nlinarith");
    ladder.insert(0, "nlinarith");
    reordered[4]["data"] = json!(format!(
        "vrml: no ladder rung closed the goal (tried [{}])",
        ladder.join(", ")
    ));
    assert_eq!(
        open_goals(dir.path(), &input, &[], run(&reordered)).open_obligations(),
        error.open_obligations()
    );

    for (index, field, value) in [
        (4, "pos", json!(null)),
        (4, "endPos", json!(null)),
        (4, "pos", position((1, 0))),
        (4, "pos", json!({"line":"1", "column":0})),
        (4, "isSilent", json!(true)),
        (0, "fileName", json!("Other.lean")),
        (2, "kind", json!("trace")),
    ] {
        let mut rows = messages.clone();
        rows[index][field] = value;
        let result = run(&rows);
        assert!(result.ends_with(VERDICT), "{result}");
        unattributed(open_goals(dir.path(), &input, &[], result));
    }
    for (field, value) in [
        ("fileName", "Other.lean"),
        ("severity", "warning"),
        ("data", "syntax error"),
        ("data", "timeout"),
        (
            "data",
            "vrml: no ladder rung closed the goal (tried [grind, timeout])",
        ),
    ] {
        let mut rows = messages.clone();
        let mut extra = rows[4].clone();
        extra[field] = json!(value);
        rows.push(extra);
        let result = run(&rows);
        assert!(result.ends_with("DIAGNOSTICS ERROR\n"), "{result}");
        assert!(!result.contains(LOCATIONS));
    }
}
