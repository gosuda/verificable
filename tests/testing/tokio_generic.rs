//! A concrete async call needs both the selected type in the contract
//! and a runtime in which the original body can spawn its task.
use super::{command, json, target, unsafe_code::method};

const ID: &str = r"
#[hax_lib::ensures(|r| T::eq(&r, &x))]
pub async fn id<T: Copy + Eq + Send + 'static>(x: T) -> T {
    tokio::spawn(async move { x }).await.unwrap()
}
";
const CALL: &str = "id::<u8>";

#[test]
fn prove_still_tests_the_concrete_async_call_on_real_tokio() {
    let report = json(&mut command(&["--function", CALL, "--prove"]), ID);
    assert_eq!(report["exit_code"], 6, "{report}");
    assert_eq!(report["scope"], "function");
    assert_eq!(report["file_verified"], false);
    let row = target(&report, CALL);
    assert_eq!(row["status"], "tested");
    assert_eq!(row["property"], "contracts");
    let run = method(row, "pbt");
    assert_eq!(run["status"], "passed");
    assert_eq!(run["inputs"], 256);
    for name in ["schedules", "cancellation"] {
        let run = method(row, name);
        assert_eq!(run["status"], "not_applicable");
        assert_eq!(run["inputs"], 0);
    }
}

#[test]
fn tokio_input_replay_requires_the_same_concrete_type() {
    let bad = ID.replace("T::eq", "!T::eq");
    let report = json(&mut command(&["--function", CALL, "--prove"]), &bad);
    assert_eq!(report["exit_code"], 7, "{report}");
    let failure = &target(&report, CALL)["failure"];
    assert_eq!(failure["method"], "pbt");
    assert_eq!(failure["kind"], "ensures_violated");
    assert!(failure["order"].as_array().unwrap().is_empty());
    let token = failure["replay"].as_str().unwrap();
    let replay = |call: &str| json(&mut command(&["--function", call, "--replay", token]), &bad);
    let again = replay(CALL);
    assert_eq!(again["exit_code"], 7, "{again}");
    let row = target(&again, CALL);
    assert_eq!(method(row, "pbt")["inputs"], 1);
    for key in ["input", "result", "kind", "replay"] {
        assert_eq!(row["failure"][key], failure[key], "{again}");
    }
    let other = replay("id::<u16>");
    assert_eq!(other["exit_code"], 2, "{other}");
    assert_eq!(other["status"], "input_error");
}
