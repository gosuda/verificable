//! A test calls one instantiation of the original function, including its
//! bounds and body. Other instantiations are separate test targets.
use super::{command, json, run, target};
use verificable::testing::{Method, Status, Tester};

const ID: &str = r"
#[hax_lib::requires(x != T::default())]
#[hax_lib::ensures(|result| result == x)]
pub fn id<T>(x: T) -> T where T: Copy + Default + PartialEq { x }
";

#[test]
fn explicit_type_preserves_contracts_and_is_only_tested_even_with_prove() {
    let value = json(&mut command(&["--prove", "--function", "id::<u8>"]), ID);
    assert_eq!(value["exit_code"], 6, "{value}");
    assert_eq!(value["scope"], "function");
    assert_eq!(value["file_verified"], false);
    let row = target(&value, "id::<u8>");
    assert_eq!(row["property"], "contracts");
    assert_eq!(row["methods"].as_array().unwrap().len(), 1);
    assert_eq!(row["methods"][0]["name"], "pbt");
    assert_eq!(row["methods"][0]["inputs"], 255);
    assert_eq!(row["methods"][0]["filtered"], 1);
    assert_eq!(row["methods"][0]["exhaustive"], true);
}

#[test]
fn type_and_const_arguments_both_reach_the_body_and_the_contract() {
    let source = r"
        #[hax_lib::requires(N > 0)]
        #[hax_lib::ensures(|r| r == xs[0] && xs.len() == N)]
        fn first<T: Copy + PartialEq, const N: usize>(xs: [T; N]) -> T {
            xs[0]
        }
    ";
    let value = json(
        &mut command(&["--cases", "12", "--function", "first::<u16, 4>"]),
        source,
    );
    assert_eq!(value["exit_code"], 6, "{value}");
    let row = target(&value, "first::<u16, 4>");
    assert_eq!(row["methods"][0]["inputs"], 12);
    assert_eq!(row["property"], "contracts");
}

#[test]
fn replay_is_for_one_concrete_instance_and_preserves_the_minimal_input() {
    let bad = ID.replace("{ x }", "{ T::default() }");
    let name = "id::<u8>";
    let value = json(&mut command(&["--function", name]), &bad);
    assert_eq!(value["exit_code"], 7, "{value}");
    let failure = &target(&value, name)["failure"];
    assert_eq!(failure["kind"], "ensures_violated");
    assert_eq!(failure["input"]["x"], "1");
    assert_eq!(failure["result"], "0");
    let token = failure["replay"].as_str().unwrap();
    let replay = |name: &str| json(&mut command(&["--function", name, "--replay", token]), &bad);
    let again = replay(name);
    assert_eq!(again["exit_code"], 7, "{again}");
    let repeated = &target(&again, name)["failure"];
    for field in ["input", "result", "kind", "replay"] {
        assert_eq!(failure[field], repeated[field], "{again}");
    }
    let other = replay("id::<u16>");
    assert_eq!(other["exit_code"], 2, "{other}");
    let output = run(&mut command(&["--function", name]), &bad);
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(text.contains("--function 'id::<u8>' --replay "), "{text}");
}

#[test]
fn bare_names_never_choose_a_type_and_a_wrapper_keeps_its_scope() {
    let source = format!("{ID} fn wrapped(x: u8) -> u8 {{ id::<u8>(x) }}");
    let tester = Tester::default();
    let only = |name| tester.plan(&source, Some(name)).unwrap();
    assert_eq!(only("id").targets[0].status, Status::Unsupported);
    assert_eq!(only("wrapped").targets[0].required(), [Method::Pbt]);
    let report = tester.test(&source, Some("wrapped")).unwrap();
    assert_eq!(report.exit_code(), 6, "{}", report.text("-"));
    assert_eq!(report.targets.len(), 1);
    assert_eq!(report.targets[0].name, "wrapped");
}

#[test]
fn invalid_or_missing_arguments_are_never_filled_in_or_sent_to_lean() {
    let source = "fn pair<T, const N: u8>(x: T) -> T { x } fn plain(x: u8) -> u8 { x }";
    for (name, message) in [
        ("plain::<u8>", "no type or const"),
        ("pair::<u8>", "expects 2"),
        ("pair::<u8, 256>", "const N"),
        ("pair::<u8, true>", "const N"),
        ("pair::<4, u8>", "type"),
        ("pair::<_, 4>", "concrete"),
        ("pair::<u8, { panic!() }>", "literal"),
        ("pair::<Store, 4>", "wrapper"),
    ] {
        let value = json(
            command(&["--prove", "--function", name]).env("PATH", ""),
            source,
        );
        assert_eq!(value["exit_code"], 2, "{name}: {value}");
        let reason = value["error"]["message"]
            .as_str()
            .or(value["targets"][0]["reason"].as_str())
            .unwrap();
        assert!(reason.contains(message), "{name}: {value}");
    }
}

#[test]
fn rust_enforces_the_actual_trait_bound() {
    let source = "pub fn sorted<T: Ord>(x: T) -> T { x }";
    let value = json(&mut command(&["--function", "sorted::<f32>"]), source);
    let row = target(&value, "sorted::<f32>");
    assert_eq!(value["error"]["stage"], "test-build", "{value}");
    assert!(row["reason"].as_str().unwrap().contains("trait bound"));
    assert_eq!(row["status"], "incomplete");
    assert_eq!(row["methods"][0]["inputs"], 0);
}

#[test]
fn a_file_checks_explicit_calls_once_and_only_the_failing_type_replays() {
    let source = r"
        #[hax_lib::ensures(|r| r == x)]
        fn keep<T: Copy + PartialEq + Default>(x: T) -> T {
            if std::mem::size_of::<T>() == 1 { T::default() } else { x }
        }
        fn byte(x: u8) -> u8 { keep::<u8>(keep::<u8>(x)) }
        fn word(x: u32) -> u32 { keep::<u32>(x) }
    ";
    let value = json(&mut command(&["--cases", "10", "--prove"]), source);
    assert_eq!(value["scope"], "file");
    assert_eq!(value["exit_code"], 7, "{value}");
    let names: Vec<_> = value["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["keep::<u8>", "keep::<u32>", "byte", "word"]);
    let bad = target(&value, "keep::<u8>");
    assert_eq!(bad["failure"]["input"]["x"], "1");
    for name in ["keep::<u32>", "byte", "word"] {
        assert_eq!(target(&value, name)["status"], "tested", "{value}");
    }
    let token = bad["failure"]["replay"].as_str().unwrap();
    let again = json(
        &mut command(&["--function", "keep::<u8>", "--replay", token]),
        source,
    );
    assert_eq!(again["exit_code"], 7, "{again}");
    assert_eq!(target(&again, "keep::<u8>")["failure"]["replay"], token);
}

#[test]
fn discovery_uses_no_inference_or_calls_from_other_scopes() {
    let source = r"
        fn id<T>(x: T) -> T { x }
        fn inferred(x: bool) -> bool { id(x) }
        fn shadow() -> u32 {
            fn id<T>(x: T) -> T { x }
            id::<u32>(2)
        }
        fn typed(x: u8) -> u8 { id::<u8>(x) }
        #[cfg(test)]
        mod tests { fn use_it() { super::id::<i32>(0); } }
        #[cfg(any())]
        fn gone(x: i64) -> i64 { id::<i64>(x) }
    ";
    let tester = Tester::default();
    let plan = tester.plan(source, None).unwrap();
    let names: Vec<_> = plan
        .targets
        .iter()
        .map(|t| t.name.as_str())
        .filter(|name| name.starts_with("id::<"))
        .collect();
    assert_eq!(names, ["id::<u8>"]);
    let bare = tester.plan(source, Some("id")).unwrap();
    assert_eq!(bare.targets[0].status, Status::Unsupported);
    let wrapper = tester.test(source, Some("inferred")).unwrap();
    assert_eq!(wrapper.exit_code(), 6, "{}", wrapper.text("-"));
}
