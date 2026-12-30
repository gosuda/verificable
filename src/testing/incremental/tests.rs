use super::*;
use crate::testing::analyze;

fn candidate(source: &str) -> Option<(TestTarget, Domain)> {
    let tester = Tester::default();
    let file = analyze::analyze(source).unwrap();
    let (mut report, selected) = tester.prepare(&file, Some("subject"), false).unwrap();
    let target = report.targets.pop().unwrap();
    assert_eq!(target.status, Status::Incomplete, "{target:?}");
    let inputs = Inputs::new(&tester, source, &file, false)?;
    let (_, _, domain) = inputs.request(selected[0], &target)?;
    Some((target, domain))
}

#[test]
fn reject_unconfirmed_or_inconsistent_method_counts() {
    let (target, domain) = candidate("fn subject(x: i8) -> i8 { x }").unwrap();
    let passed = json!({"method": "pbt", "status": "passed", "inputs": 256, "filtered": 0,
        "attempts": 256, "duplicates": 0, "guided": 0, "exhaustive": true});
    let read = |v: &Value| decode(v, &target, domain);
    assert!(read(&passed).is_some());
    for (name, bad) in [
        ("status", json!("failed")),
        ("method", json!("miri")),
        ("failure", json!(null)),
        ("guided", json!(1)),
        ("exhaustive", json!(false)),
        ("duplicates", json!(u64::MAX)),
        ("attempts", json!(null)),
    ] {
        let mut value = passed.clone();
        value[name] = bad;
        assert!(read(&value).is_none(), "{value}");
    }
    let mut short = passed;
    short["inputs"] = json!(1);
    short["attempts"] = json!(1);
    assert!(read(&short).is_none());
}

#[test]
fn bypass_external_observations_and_other_execution_methods() {
    for source in [
        "fn subject(x: i8) -> u32 { line!() }",
        "fn subject(x: i8) -> u32 { use std::process::id as pid; pid() }",
        "fn subject(x: i8) -> bool { std::env::args().next().is_some() }",
        "fn subject(x: i8) -> u32 { let _ = std::mem::size_of::<i8>(); ::std::process::id() }",
        "fn subject(x: i8) -> usize { &x as *const i8 as usize }",
        "unsafe fn subject(x: i8) -> i8 { x }",
        "async fn subject(x: i8) -> i8 { tokio::time::sleep(std::time::Duration::ZERO).await; x }",
    ] {
        assert!(candidate(source).is_none(), "{source}");
    }
}
