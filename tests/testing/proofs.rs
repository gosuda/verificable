//! The Rust field and its JSON representation describe completed proofs.
use super::*;
use std::time::Duration;
use verificable::{Error, Scope, Workspace, testing::TestReport};

const DOUBLE: &str = "pub fn double(n: u8) -> u8 { n * 2 }";

fn unproved(report: &TestReport, code: u8, status: Status) {
    assert_eq!(report.exit_code(), code, "{report:?}");
    assert_eq!(report.targets[0].status, status);
    assert!(!report.file_verified, "{report:?}");
    assert_eq!(report.json()["file_verified"], report.file_verified);
}

#[test]
fn selecting_a_file_does_not_verify_it() {
    let tester = Tester::default();
    for (function, scope) in [(None, Scope::File), (Some("double"), Scope::Function)] {
        for report in [
            tester.plan(DOUBLE, function).unwrap(),
            tester.test(DOUBLE, function).unwrap(),
        ] {
            assert_eq!(report.scope, scope);
            unproved(&report, 8, Status::ProofRequired);
        }
    }
}

#[test]
fn proof_errors_and_timeouts_never_verify_a_file() {
    let mut tester = Tester {
        prove: true,
        ..Tester::default()
    };
    // An existing directory makes the proof fail even with all tools installed.
    let workspace = Workspace::create(None).unwrap();
    tester.verifier.keep = Some(workspace.dir().to_owned());
    let error = tester.test(DOUBLE, None).unwrap();
    assert!(matches!(error.error, Some(Error::Io(_))), "{error:?}");
    unproved(&error, 3, Status::ProofRequired);

    tester.verifier.keep = None;
    tester.verifier.timeout = Duration::from_nanos(1);
    let timeout = tester.test(DOUBLE, None).unwrap();
    assert!(matches!(timeout.error, Some(Error::Timeout(_))));
    unproved(&timeout, 124, Status::TimedOut);
}

#[test]
fn too_few_distinct_inputs_stop_proofs_before_workspace_creation() {
    let source = r"
#[hax_lib::ensures(|ok| ok == (n < 10))]
pub fn digit(n: u8) -> bool { n < 10 }

#[hax_lib::requires(bytes.len() == 0)]
#[hax_lib::ensures(|ok| ok)]
pub fn blank(bytes: &[u8]) -> bool { bytes.is_empty() }
";
    let workspace = Workspace::create(None).unwrap();
    let keep = workspace.dir().join("mixed");
    let value = json(
        &mut command(&["--cases", "2", "--prove", "--keep", keep.to_str().unwrap()]),
        source,
    );
    assert_eq!(value["exit_code"], 8, "{value}");
    assert_eq!(value["file_verified"], false);
    assert!(value["error"].is_null());
    let blank = target(&value, "blank");
    assert_eq!(blank["status"], "incomplete");
    let method = &blank["methods"][0];
    assert_eq!(method["attempts"], 40);
    assert_eq!(method["inputs"], 1);
    assert!(method["reason"].as_str().unwrap().contains("only 1 of 2"));
    let digit = target(&value, "digit");
    assert_eq!(digit["status"], "proof_required");
    assert!(digit["reason"].as_str().unwrap().contains("did not start"));
    assert!(keep.is_dir());
    assert!(!keep.join("proof").exists());
}
