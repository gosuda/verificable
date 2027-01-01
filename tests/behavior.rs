//! The public compare --behavior protocol, including fresh generated Rust.
use serde_json::{Value, json};
use std::{
    fs,
    process::{Command, Output},
    time::Duration,
};
use verificable::{
    Verifier,
    testing::{Tester, behavior::Status},
};

const OLD: &str = "#[hax_lib::ensures(|r| r <= 5)]\n\
pub fn discount(quantity: u32) -> u32 { if quantity >= 10 { 5 } else { 0 } }";

fn run(old: &str, new: &str, flags: &[&str], code: i32) -> Output {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let before = root.join("old file.rs");
    let after = root.join("--current.rs");
    fs::write(&before, old).unwrap();
    fs::write(&after, new).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .current_dir(root)
        .args(["verificable", "compare", "--baseline", "old file.rs"])
        .args(flags)
        .args(["--", "--current.rs"])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(code), "{out:?}");
    assert_eq!(fs::read_to_string(&before).unwrap(), old);
    assert_eq!(fs::read_to_string(&after).unwrap(), new);
    assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    out
}

fn report(old: &str, new: &str, flags: &[&str], code: i32) -> Value {
    let mut args = vec!["--behavior", "--json"];
    args.extend(flags);
    let out = run(old, new, &args, code);
    let text = String::from_utf8(out.stdout).unwrap();
    assert_eq!(text.lines().count(), 1, "{text}");
    let v: Value = serde_json::from_str(&text).unwrap();
    assert_eq!(v["exit_code"], code);
    assert_eq!(v["recheck"]["replayed"], 0);
    assert_eq!(v["recheck"]["theorems"], json!([]));
    assert_ne!(v["status"], "verified");
    assert_ne!(v["status"], "equivalent");
    assert_ne!(v["behavior"]["status"], "verified");
    assert_ne!(v["behavior"]["status"], "equivalent");
    v
}

fn target<'a>(v: &'a Value, name: &str) -> &'a Value {
    v["behavior"]["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["name"] == name)
        .unwrap_or_else(|| panic!("missing {name} in {v}"))
}

fn change<'a>(v: &'a Value, kind: &str) -> &'a Value {
    v["changes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|row| row["kind"] == kind)
        .unwrap_or_else(|| panic!("missing {kind} in {v}"))
}

#[test]
fn discount_change_survives_shrinking_and_replays_on_the_same_input() {
    let new = OLD.replace(">=", ">");
    let plain = run(OLD, &new, &["--json"], 0);
    let plain: Value = serde_json::from_slice(&plain.stdout).unwrap();
    assert_eq!(plain["status"], "unchanged");
    assert!(plain.get("behavior").is_none());

    let v = report(OLD, &new, &["--incremental"], 5);
    assert_eq!(v["incremental"]["bypassed"], 1);
    assert_eq!(v["incremental"]["reused"], 0);
    assert_eq!(v["incremental"]["stored"], 0);
    assert_eq!(v["changes"], json!([]));
    assert_eq!(v["status"], "review_required");
    assert_eq!(v["review_required"], true);
    assert_eq!(v["behavior"]["status"], "changed");
    assert_eq!(v["behavior"]["seed"], 0);
    assert_eq!(v["behavior"]["edition"], "2024");
    assert_eq!(v["behavior"]["cases"], 1000);
    let w = &target(&v, "discount")["witness"];
    assert_eq!(w["input"], json!({"quantity": "10"}));
    assert_eq!(w["differences"], json!(["return"]));
    assert_eq!(w["old"]["result"], "5");
    assert_eq!(w["new"]["result"], "0");
    assert_eq!(w["replay"], "v1-0a");
    assert_eq!(w["shrunk"], true);
    assert_eq!(w["reproduced"], true);
    let token = w["replay"].as_str().unwrap();
    // The token must also replay in ordinary PBT, independently of the
    // comparison runner. Give it a deliberately false property at 10.
    let sampled = Tester {
        replay: Some(token.into()),
        ..Tester::default()
    }
    .sample(&OLD.replace("r <= 5", "r == 0"), "discount")
    .unwrap()
    .json();
    let failure = &sampled["targets"][0]["failure"];
    assert_eq!(failure["input"], w["input"]);
    assert_eq!(failure["replay"], w["replay"]);
    assert_eq!(failure["result"], w["old"]["result"]);
    let args = [
        "--function",
        "discount",
        "--replay",
        token,
        "--edition",
        "2021",
        "--seed",
        "42",
    ];
    let repeated = report(OLD, &new, &args, 5);
    assert_eq!(repeated["behavior"]["inputs"], 1);
    assert_eq!(repeated["behavior"]["replay"], true);
    assert_eq!(repeated["behavior"]["edition"], "2021");
    assert_eq!(repeated["behavior"]["seed"], 42);
    let again = &target(&repeated, "discount")["witness"];
    for key in ["input", "old", "new", "replay"] {
        assert_eq!(again[key], w[key]);
    }
    let fixed = report(OLD, OLD, &args, 8);
    assert_eq!(fixed["behavior"]["inputs"], 1);
    assert_eq!(target(&fixed, "discount")["status"], "incomplete");
}

#[test]
fn text_names_the_two_returns_and_quotes_both_files_for_replay() {
    let new = OLD.replace(">=", ">");
    let out = run(
        OLD,
        &new,
        &["--behavior", "--edition", "2018", "--seed", "11"],
        5,
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(
        text.contains("changed discount(10): old 5, new 0"),
        "{text}"
    );
    assert!(text.contains("review_required=true"));
    assert!(text.contains("cargo verificable compare --baseline 'old file.rs' --behavior --function discount --edition 2018 --seed 11 --replay v1-0a -- --current.rs"), "{text}");
}

#[test]
fn unchanged_refactor_is_only_tested_and_counts_distinct_input_pairs_once() {
    let new = OLD.replace("quantity >= 10", "quantity > 9");
    let v = report(OLD, &new, &["--cases", "37", "--seed", "99"], 6);
    assert_eq!(v["changes"], json!([]));
    assert_eq!(v["review_required"], false);
    assert_eq!(v["status"], "tested");
    assert_eq!(v["behavior"]["status"], "tested");
    assert_eq!(v["behavior"]["seed"], 99);
    assert_eq!(v["behavior"]["inputs"], 37);
    assert_eq!(v["behavior"]["cases"], 37);
    let row = target(&v, "discount");
    assert_eq!(row["status"], "tested");
    assert_eq!(row["inputs"], 37);
    assert_eq!(row["filtered"], 0);
    assert_eq!(row["exhaustive"], false);
    assert!(row["witness"].is_null());
}

#[test]
fn unannotated_code_shrinks_and_tracks_return_panic_and_mutation_separately() {
    let old = r#"
        fn threshold(x:u32) -> bool { false }
        fn changed_panic(x:u8) -> u8 { if x == 11 { panic!("old payload") } x }
        fn same_panic(x:bool) -> u8 { panic!("old payload") }
        fn update(x:&mut u8, y:&mut bool) -> u8 { *x=2; *y=true; 4 }
        fn before_panic(x:&mut u8) { *x=2; panic!("old payload") }
        fn slice(bytes:&mut [u8]) { if let Some(x)=bytes.first_mut() { *x=2; } }
        struct Wallet { balance: u8 }
        impl Wallet { fn set(&mut self) { self.balance=2; } }
    "#;
    let new = old
        .replace("{ false }", "{ x >= 73 }")
        .replace("== 11", "== 12")
        .replace("old payload", "new payload")
        .replace("=2;", "=3;");
    let v = report(old, &new, &["--seed", "42", "--cases", "64"], 5);
    let w = &target(&v, "threshold")["witness"];
    assert_eq!(w["input"]["x"], "73");
    assert_eq!(w["shrunk"], true);
    let w = &target(&v, "changed_panic")["witness"];
    assert_eq!(w["differences"], json!(["panic"]));
    assert_eq!(w["input"]["x"], "11");
    assert_eq!(w["old"]["panicked"], true);
    assert!(w["old"]["result"].is_null());
    assert_eq!(w["new"]["result"], "11");
    let same = target(&v, "same_panic");
    assert_eq!(same["status"], "tested");
    assert_eq!(same["inputs"], 2);
    assert!(!v.to_string().contains("payload"));
    let w = &target(&v, "update")["witness"];
    assert_eq!(w["differences"], json!(["mutation"]));
    assert_eq!(w["old"]["after"], json!({"x":"2","y":"true"}));
    assert_eq!(w["new"]["after"], json!({"x":"3","y":"true"}));
    assert_eq!(w["old"]["result"], w["new"]["result"]);
    let w = &target(&v, "before_panic")["witness"];
    assert_eq!(w["differences"], json!(["mutation"]));
    assert_eq!(w["old"]["panicked"], true);
    assert_eq!(w["new"]["panicked"], true);
    let w = &target(&v, "slice")["witness"];
    assert_eq!(w["input"]["bytes"], "[0]");
    assert_eq!(w["new"]["after"]["bytes"], "[3]");
    let w = &target(&v, "Wallet::set")["witness"];
    assert_eq!(w["old"]["after"]["self"], "Wallet { balance: 2 }");
    assert_eq!(w["new"]["after"]["self"], "Wallet { balance: 3 }");
}

#[test]
fn both_requires_must_accept_before_either_body_runs_and_contract_review_survives() {
    // Exiting would kill the harness even if we later discarded the value.
    let old = r#"
        #[hax_lib::requires(x >= 100)]
        #[hax_lib::ensures(|r| false)]
        fn guarded(x:u8) -> u8 { if x > 109 { std::process::exit(0); } x }
    "#;
    let new = old
        .replace("x >= 100", "x <= 109")
        .replace("x > 109", "x < 100")
        .replace("|r| false", "|r| true");
    let v = report(old, &new, &[], 5);
    assert_eq!(v["review_required"], true);
    assert_eq!(v["behavior"]["status"], "tested");
    let row = target(&v, "guarded");
    assert_eq!(row["inputs"], 10);
    assert_eq!(row["filtered"], 246);
    assert_eq!(row["exhaustive"], true);
    assert_eq!(change(&v, "requires")["before"], "x >= 100");
    assert_eq!(change(&v, "requires")["after"], "x <= 109");
    assert_eq!(change(&v, "ensures")["before"], "|r| false");
    let replay = report(
        old,
        &new,
        &["--function", "guarded", "--replay", "v1-00"],
        5,
    );
    assert_eq!(replay["behavior"]["status"], "incomplete");
    assert_eq!(replay["behavior"]["inputs"], 0);
    assert_eq!(replay["behavior"]["filtered"], 1);
}

#[test]
fn requires_only_generates_intersection_and_stops_before_a_panicking_guard() {
    let old = r#"
        #[hax_lib::requires(n > 900_000_000)]
        fn narrow(n:u32) -> u32 { n }
        #[hax_lib::requires(x == 1)]
        fn disjoint(x:u8) -> u8 { std::process::exit(0) }
        #[hax_lib::requires(y+1 > 0)]
        fn broken(y:u8) -> bool { true }
    "#;
    let new = old
        .replace("n > 900_000_000", "n < 900_000_100")
        .replace("x == 1", "x == 2")
        .replace("y+1 > 0", "y != 0");
    let v = report(old, &new, &["--cases", "31"], 5);
    assert_eq!(v["behavior"]["status"], "incomplete");
    let narrow = target(&v, "narrow");
    assert_eq!(narrow["status"], "tested");
    assert_eq!(narrow["inputs"], 31);
    assert!(narrow["guided"].as_u64().unwrap() >= 31);
    let disjoint = target(&v, "disjoint");
    assert_eq!(disjoint["status"], "incomplete");
    assert_eq!(disjoint["inputs"], 0);
    assert_eq!(disjoint["filtered"], 256);
    let broken = target(&v, "broken");
    assert_eq!(broken["status"], "incomplete");
    assert_eq!(broken["witness"]["kind"], "requires_panicked");
    assert_eq!(broken["witness"]["side"], "old");
    assert_eq!(broken["witness"]["input"]["y"], "255");
    assert!(broken["witness"]["old"].is_null());
    assert!(broken["witness"]["new"].is_null());
}

#[test]
fn repeated_calls_detect_each_unstable_side_before_cross_version_comparison() {
    let old = r#"
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        fn left(x:bool) -> usize { NEXT.fetch_add(1, SeqCst) }
        fn right(x:bool) -> usize { NEXT.fetch_add(0, SeqCst) }
        fn both(x:bool) -> usize { NEXT.fetch_add(3, SeqCst) }
        fn mutation(x:&mut u8) { *x = NEXT.fetch_add(2, SeqCst) as u8; }
        fn panics(x:bool) { if NEXT.fetch_add(1, SeqCst) % 2 == 0 { panic!() } }
    "#;
    let new = old
        .replace("fetch_add(0,", "fetch_add(4,")
        .replace("fetch_add(1,", "fetch_add(0,");
    let v = report(old, &new, &[], 8);
    assert_eq!(v["review_required"], false);
    assert_eq!(v["behavior"]["status"], "unstable");
    for (name, side) in [
        ("left", "old"),
        ("right", "new"),
        ("both", "both"),
        ("mutation", "both"),
        ("panics", "old"),
    ] {
        let row = target(&v, name);
        assert_eq!(row["status"], "unstable", "{row}");
        let w = &row["witness"];
        assert_eq!(w["side"], side);
        assert_eq!(w["differences"], json!([]));
        if side != "new" {
            assert_ne!(w["old"], w["old_repeat"]);
        }
        if side != "old" {
            assert_ne!(w["new"], w["new_repeat"]);
        }
    }
    // Testing one file must still refuse mutable statics.
    let normal = Tester::default().plan(old, Some("left")).unwrap();
    assert!(
        normal.targets[0]
            .reason
            .as_deref()
            .unwrap()
            .contains("static NEXT")
    );
}

#[test]
fn skip_reasons_are_per_target_and_dont_hide_an_independent_check() {
    let old = r#"
        struct Hidden(u8);
        fn hidden(x:u8) -> Hidden { std::process::exit(0) }
        fn gone(x:u8) -> u8 { x }
        fn signature(x:u8) -> u8 { x }
        type Count = u8;
        fn alias(n:Count) -> Count { n }
        async fn future(x:u8) -> u8 { x }
        fn keep(b:bool) -> bool { b }
        fn bad(x:*const u8) -> bool { x.is_null() }
    "#;
    let new = old
        .replace("fn gone", "fn added")
        .replace("signature(x:u8) -> u8", "signature(x:u32) -> u32")
        .replace("type Count = u8", "type Count = u16");
    let v = report(old, &new, &[], 5);
    assert_eq!(v["behavior"]["status"], "incomplete");
    assert_eq!(v["behavior"]["inputs"], 2);
    assert_eq!(target(&v, "keep")["status"], "tested");
    for (name, reason) in [
        ("hidden", "cannot be compared"),
        ("signature", "signature"),
        ("gone", "removed"),
        ("added", "new function"),
        ("alias", "type changed"),
        ("future", "async"),
        ("bad", "input generator"),
    ] {
        let row = target(&v, name);
        assert_eq!(row["status"], "skipped", "{row}");
        assert_eq!(row["inputs"], 0);
        assert!(row["reason"].as_str().unwrap().contains(reason), "{row}");
        assert!(row["witness"].is_null());
    }
    assert_eq!(change(&v, "signature")["target"], "signature");
    assert_eq!(change(&v, "target_removed")["target"], "gone");
    assert_eq!(change(&v, "target_added")["target"], "added");
}

#[test]
fn errors_no_common_cases_and_a_truncated_program_cannot_pass() {
    let code = "#[hax_lib::requires(false)] fn foo(x:u8) -> u8 { x }";
    let v = report(code, code, &[], 8);
    assert_eq!(target(&v, "foo")["status"], "incomplete");
    assert_eq!(v["behavior"]["inputs"], 0);
    let dies = "fn early(x: bool) -> bool { println!(\"PRIVATE\"); std::process::exit(0) }";
    let v = report(dies, dies, &[], 3);
    assert_eq!(v["behavior"]["status"], "tool_error");
    assert_eq!(v["behavior"]["error"]["kind"], "evidence");
    assert!(!v.to_string().contains("PRIVATE"));
    let malformed = "pub fn discount(quantity:u32) -> u32 { PRIVATE }";
    let v = report(malformed, malformed, &[], 3);
    assert_eq!(v["behavior"]["error"]["stage"], "test-build");
    assert!(!v.to_string().contains("PRIVATE"));
    let tester = Tester {
        verifier: Verifier {
            timeout: Duration::ZERO,
            ..Verifier::default()
        },
        ..Tester::default()
    };
    let report = tester.compare_behavior(OLD, OLD, None).unwrap();
    assert_eq!(report.status(), Status::Timeout);
    assert_eq!(report.targets[0].inputs, 0);
}

#[test]
fn no_sample_can_pass_for_all_skips_or_an_insufficient_budget() {
    let opaque = "struct Secret; fn hidden(x:bool) -> Secret { Secret }";
    let v = report(opaque, opaque, &[], 8);
    assert_eq!(target(&v, "hidden")["status"], "skipped");
    assert_eq!(v["behavior"]["inputs"], 0);
    let narrow = "#[hax_lib::requires(x == 1000)] fn exactly(x: u32) -> u32 { x }";
    let v = report(narrow, narrow, &["--cases", "5"], 8);
    assert_eq!(v["behavior"]["inputs"], 1);
    assert!(
        target(&v, "exactly")["reason"]
            .as_str()
            .unwrap()
            .contains("only 1 of 5")
    );
    let v = report(OLD, "", &["--function", "discount"], 5);
    assert_eq!(target(&v, "discount")["status"], "skipped");
    assert_eq!(change(&v, "target_removed")["target"], "discount");
    let v = report("", OLD, &["--function", "discount"], 5);
    assert_eq!(change(&v, "target_added")["target"], "discount");
}

#[test]
fn concrete_generic_replay_is_bound_to_the_selected_type() {
    let old = "fn choose<T:Copy>(a:T,b:T)->T { a }";
    let new = &old.replace("{ a }", "{ b }");
    let v = report(old, new, &["--function", "choose::<bool>"], 5);
    let w = &target(&v, "choose::<bool>")["witness"];
    // Both one-true pairs are minimal. Removing one tape choice can
    // move the true value to the first argument.
    assert_ne!(w["input"]["a"], w["input"]["b"]);
    assert_eq!(w["old"]["result"], w["input"]["a"]);
    assert_eq!(w["new"]["result"], w["input"]["b"]);
    let token = w["replay"].as_str().unwrap();
    assert!(token.starts_with("g1-"));
    let again = report(
        old,
        new,
        &["--function", "choose::<bool>", "--replay", token],
        5,
    );
    assert_eq!(target(&again, "choose::<bool>")["witness"]["replay"], token);
    report(
        old,
        new,
        &["--function", "choose::<u8>", "--replay", token],
        2,
    );
}

#[test]
fn exact_values_include_float_bits_borrowed_data_and_complete_long_results() {
    let old = r#"
        fn text(x:bool)->String { "x".repeat(600) + "a" }
        fn borrowed(x:&str)->&str { x }
        fn nan(x:bool)->f32 { f32::from_bits(0x7fc00001) }
        fn nested(x:bool)->Option<Result<(u8,bool),String>> { Some(Ok((1, x))) }
    "#;
    let new = old
        .replace("+ \"a\"", "+ \"b\"")
        .replace("->&str { x }", "->&str { \"\" }")
        .replace("0x7fc00001", "0x7fc00002")
        .replace("((1,", "((2,");
    let v = report(old, &new, &["--cases", "30"], 5);
    for name in ["text", "borrowed", "nan", "nested"] {
        let w = &target(&v, name)["witness"];
        assert_eq!(w["differences"], json!(["return"]), "{name} {v}");
        assert_ne!(w["old"]["result"], w["new"]["result"]);
    }
    assert!(
        target(&v, "text")["witness"]["old"]["result"]
            .as_str()
            .unwrap()
            .ends_with("a\"")
    );
}

#[test]
fn invalid_or_repeated_behavior_options_are_rejected_even_before_json() {
    for args in [
        &["--behavior"][..],
        &["--recheck"],
        &["--cases", "0"],
        &["--cases", "10000001"],
        &["--seed", "-1"],
        &["--seed", "2", "--seed", "3"],
        &["--edition", "2017"],
        &["--edition", "2024", "--edition", "2018"],
        &["--timeout", "0"],
        &["--function", "absent"],
        &["--replay", "v1-00"],
        &["--function", "discount", "--replay", "invalid"],
        &[
            "--function",
            "discount",
            "--replay",
            "v1-00",
            "--replay",
            "v1-01",
        ],
    ] {
        let mut flags = vec!["--behavior"];
        flags.extend_from_slice(args);
        flags.push("--json");
        let out = run(OLD, OLD, &flags, 2);
        let v: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(v["status"], "input_error");
        assert_eq!(v["exit_code"], 2);
    }
    for extra in ["--cases", "--seed", "--timeout", "--replay"] {
        run(OLD, OLD, &[extra, "1", "--json"], 2);
    }
}

#[test]
fn a_difference_that_changes_in_a_fresh_process_is_unstable_on_replay_too() {
    let old = "fn pid(x: bool) -> i64 { let _ = std::process::id(); 0 }";
    let new = "fn pid(x: bool) -> i64 { std::process::id() as i64 }";
    for flags in [&[][..], &["--function", "pid", "--replay", "v1-00"]] {
        let v = report(old, new, flags, 8);
        assert_eq!(v["review_required"], false);
        let row = target(&v, "pid");
        assert_eq!(row["status"], "unstable");
        let w = &row["witness"];
        assert_eq!(w["side"], "new");
        assert_eq!(w["old"], w["old_repeat"]);
        assert_ne!(w["new"], w["new_repeat"]);
        assert_eq!(w["reproduced"], false);
        assert_eq!(w["differences"], json!([]));
    }
    // A declaration or proof-scope change can independently request review.
    let v = report("fn pid(x: bool) -> i64 { 0 }", new, &[], 5);
    assert_eq!(v["changes"][0]["kind"], "exclusions");
    assert_eq!(v["behavior"]["status"], "unstable");
    assert_eq!(v["review_required"], true);
}

#[test]
fn generated_names_cannot_create_a_difference_between_identical_functions() {
    let code = r#"
        fn file_name(x: bool) -> &'static str { file!() }
        fn module_name(x: bool) -> &'static str { module_path!() }
        fn location(x: bool) -> &'static str { std::panic::Location::caller().file() }
        struct Local;
        fn reflected(x: bool) -> &'static str { std::any::type_name::<Local>() }
        fn regular(x: bool) -> bool { x }
    "#;
    let v = report(code, code, &[], 8);
    assert_eq!(v["review_required"], false);
    for name in ["file_name", "module_name", "location", "reflected"] {
        let row = target(&v, name);
        assert_eq!(row["status"], "skipped", "{row}");
        assert!(
            row["reason"].as_str().unwrap().contains("generated"),
            "{row}"
        );
    }
    assert_eq!(target(&v, "regular")["status"], "tested");
}

#[test]
fn local_imports_and_missing_concrete_functions_have_independent_rows() {
    let old = r#"
        fn local(x: bool) -> usize {
            use std::sync::atomic::{AtomicUsize as Counter, Ordering};
            static ID: Counter = Counter::new(0);
            ID.fetch_add(1, Ordering::SeqCst)
        }
        fn id<T>(x: T) -> T { x }
    "#;
    let v = report(old, old, &["--function", "local"], 8);
    let row = target(&v, "local");
    assert_eq!(row["status"], "unstable", "{v}");
    assert_eq!(row["witness"]["side"], "both");
    let v = report(old, "", &["--function", "id::<u8>"], 5);
    assert_eq!(target(&v, "id::<u8>")["status"], "skipped");
    assert_eq!(change(&v, "target_removed")["target"], "id::<u8>");
}

#[test]
fn non_ascii_names_can_be_selected_for_replay() {
    let old = "fn 检查(b:bool) -> bool { b }";
    let new = "fn 检查(b:bool) -> bool { !b }";
    let v = report(old, new, &["--function", "检查", "--replay", "v1-00"], 5);
    assert_eq!(target(&v, "检查")["status"], "changed");
}

#[test]
fn shrinking_respects_both_guards_and_keeps_original_declaration_offsets() {
    let old =
        "\u{feff}// café\r\n#[hax_lib::requires(x >= 100)]\r\nfn r#gen(x:u32) -> u32 { x }\r\n";
    let new = old
        .replace("x >= 100", "x < 110")
        .replace("{ x }", "{ x + 1 }");
    let v = report(old, &new, &["--function", "r#gen", "--cases", "10"], 5);
    assert_eq!(change(&v, "requires")["before"], "x >= 100");
    assert_eq!(change(&v, "requires")["after"], "x < 110");
    let w = &target(&v, "r#gen")["witness"];
    assert_eq!(w["input"]["x"], "100", "{v}");
    assert_eq!(w["old"]["result"], "100");
    assert_eq!(w["new"]["result"], "101");
    assert_eq!(w["shrunk"], true);
    assert_eq!(w["reproduced"], true);
}

#[test]
fn comparable_records_use_fields_and_variants_without_debug() {
    let old = r#"
        #[derive(PartialEq)]
        struct Price { cents: u32, discount: f32 }
        #[derive(PartialEq)]
        enum Quote { Missing, Found(Price) }
        fn quote(x: bool) -> Option<Quote> {
            Some(if x { Quote::Found(Price { cents: 1, discount: f32::from_bits(0x7fc00001) }) }
                else { Quote::Missing })
        }
        fn mutate(x: &mut Price) { x.discount = f32::from_bits(0x7fc00001); }
        fn reset(x: &mut u8) -> u8 { *x = 1; *x }
        fn borrowed(x: &mut u8) -> &mut u8 { *x = 1; x }
    "#;
    let new = old
        .replace("0x7fc00001", "0x7fc00002")
        .replace("*x = 1", "*x = 2");
    let v = report(old, &new, &["--cases", "12"], 5);
    assert_eq!(target(&v, "borrowed")["status"], "skipped");
    let w = &target(&v, "quote")["witness"];
    assert_eq!(w["input"]["x"], "true", "{v}");
    assert_eq!(
        w["old"]["result"],
        "Some(Quote::Found(Price { cents: 1, discount: f32::from_bits(0x7fc00001) }))"
    );
    assert_eq!(
        w["new"]["result"],
        "Some(Quote::Found(Price { cents: 1, discount: f32::from_bits(0x7fc00002) }))"
    );
    assert_eq!(
        target(&v, "mutate")["witness"]["differences"],
        json!(["mutation"])
    );
    assert_eq!(
        target(&v, "reset")["witness"]["differences"],
        json!(["return", "mutation"])
    );
}

#[test]
fn an_unstable_guard_never_runs_a_body_or_counts_as_a_common_input() {
    let code = r#"
        use std::sync::atomic::{AtomicUsize, Ordering};
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        #[hax_lib::requires(NEXT.fetch_add(1, Ordering::SeqCst) % 2 == 0)]
        fn guarded(x: bool) -> u8 { std::process::exit(0) }
    "#;
    for flags in [&[][..], &["--function", "guarded", "--replay", "v1-00"]] {
        let v = report(code, code, flags, 8);
        let row = target(&v, "guarded");
        assert_eq!(row["status"], "unstable");
        assert_eq!(row["baseline_requires"], true);
        assert_eq!(row["current_requires"], true);
        assert_eq!(row["inputs"], 0);
        assert_eq!(row["witness"]["kind"], "unstable_requires");
        assert_eq!(row["witness"]["side"], "both");
        assert!(row["witness"]["old"].is_null());
        assert!(row["witness"]["new"].is_null());
        assert_eq!(v["review_required"], false);
    }
}

#[test]
fn earlier_evidence_survives_an_interrupted_run_and_a_stale_tape_never_passes() {
    let old = format!("{OLD}\nfn early() {{ std::process::exit(0) }}\nfn later() {{}}");
    let new = old.replace(">=", ">");
    let v = report(&old, &new, &[], 3);
    assert_eq!(v["status"], "tool_error");
    assert_eq!(v["review_required"], true);
    assert_eq!(target(&v, "discount")["status"], "changed");
    assert_eq!(target(&v, "early")["status"], "tool_error");
    assert_eq!(target(&v, "later")["status"], "incomplete");
    let v = report(
        &old,
        &new,
        &["--function", "discount", "--replay", "v1-0000"],
        8,
    );
    assert_eq!(v["behavior"]["inputs"], 0);
    assert_eq!(v["behavior"]["filtered"], 0);
    assert!(
        target(&v, "discount")["reason"]
            .as_str()
            .unwrap()
            .contains("does not match")
    );
}

#[test]
fn interior_state_is_read_exactly_or_explicitly_skipped() {
    let old = r#"
        use std::cell::Cell;
        use std::sync::{atomic::{AtomicUsize, Ordering}, Mutex, Condvar};
        struct State { changed: Cell<f32> }
        fn mutate(x: &mut State) { x.changed.set(f32::from_bits(0x7fc00001)) }
        fn direct(x: &mut Cell<f32>) { x.set(f32::from_bits(0x7fc00001)) }
        fn atomic(x: &mut AtomicUsize) { x.store(1, Ordering::SeqCst); }
        fn opaque(x: &mut Condvar) { x.notify_one(); }
        enum Partial { Visible, Hidden(Condvar) }
        fn sometimes(x: &mut Partial) {}
        fn lock(x: &mut Mutex<u8>) { *x.get_mut().unwrap() = 1; }
    "#;
    let new = old
        .replace("0x7fc00001", "0x7fc00002")
        .replace("store(1", "store(2")
        .replace("= 1;", "= 2;");
    let v = report(old, &new, &["--cases", "4"], 5);
    for name in ["mutate", "direct", "atomic", "lock"] {
        let row = target(&v, name);
        assert_eq!(row["status"], "changed", "{row}");
        let w = &row["witness"];
        assert_eq!(w["differences"], json!(["mutation"]));
        assert_ne!(w["old"]["after"]["x"], w["new"]["after"]["x"]);
    }
    assert_eq!(target(&v, "opaque")["status"], "skipped");
    let partial = target(&v, "sometimes");
    assert_eq!(partial["status"], "skipped");
    assert_eq!(partial["inputs"], 1, "{partial}");
}

#[test]
fn static_state_cannot_hide_a_difference_on_the_next_input() {
    let old = r#"
        use std::sync::atomic::{AtomicBool, Ordering::SeqCst};
        static S: AtomicBool = AtomicBool::new(false);
        fn f(x: bool) -> bool {
            if !x { S.store(true, SeqCst); }
            !S.load(SeqCst) && false
        }
    "#;
    let new = old.replace("&& false", "&& x");
    for flags in [&[][..], &["--replay", "v1-01"][..]] {
        let mut args = vec!["--function", "f"];
        args.extend_from_slice(flags);
        let v = report(old, &new, &args, 5);
        assert_eq!(v["changes"], json!([]));
        let row = target(&v, "f");
        assert_eq!(row["status"], "changed", "{row}");
        assert_eq!(row["exhaustive"], false);
        let w = &row["witness"];
        assert_eq!(w["input"]["x"], "true");
        assert_eq!(w["old"]["result"], "false");
        assert_eq!(w["new"]["result"], "true");
        assert_eq!(w["replay"], "v1-01");
        assert_eq!(w["reproduced"], true);
    }
}

#[test]
fn equal_pairs_of_observations_can_still_be_unstable() {
    let old = r#"
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static N: AtomicUsize = AtomicUsize::new(0);
        fn f(x: bool) -> usize { 0 }
    "#;
    let new = old.replace("{ 0 }", "{ 1 + N.fetch_add(1, SeqCst) / 2 % 2 }");
    for flags in [&[][..], &["--function", "f", "--replay", "v1-00"]] {
        let v = report(old, &new, flags, 8);
        let row = target(&v, "f");
        assert_eq!(row["status"], "unstable", "{row}");
        assert_eq!(v["review_required"], false);
        let w = &row["witness"];
        assert_eq!(w["side"], "new", "{w}");
        assert_eq!(w["old"], w["old_repeat"]);
        assert_eq!(w["new"]["result"], "1");
        assert_eq!(w["new_repeat"]["result"], "2");
        assert_eq!(w["input"]["x"], "false");
        assert_eq!(w["differences"], json!([]));
    }
    // Adding the static only on the new side also changes proof coverage.
    // The independent review must not promote an unstable body to changed.
    let added = report("fn f(x: bool) -> usize { 0 }", &new, &[], 5);
    assert_eq!(added["changes"][0]["kind"], "exclusions");
    assert_eq!(added["behavior"]["status"], "unstable");
    assert_eq!(target(&added, "f")["witness"]["side"], "new");

    // Drift alone is observable before a sufficiently delayed disagreement.
    let delayed = report(old, &new.replace("/ 2", "/ 8"), &[], 8);
    let row = target(&delayed, "f");
    assert_eq!(row["status"], "skipped", "{row}");
    assert_eq!(row["inputs"], 0);
    assert!(row["witness"].is_null());
}

#[test]
fn a_module_alias_can_change_the_signature_without_changing_its_spelling() {
    let old = "mod m { pub type R = u8; } fn f(x: bool) -> m::R { 0 }";
    let new = old.replace("u8", "u16");
    let v = report(old, &new, &["--function", "f"], 5);
    let row = target(&v, "f");
    assert_eq!(row["status"], "skipped", "{row}");
    assert!(row["reason"].as_str().unwrap().contains("type"));
    assert_eq!(row["inputs"], 0);
    assert_eq!(v["review_required"], true);
    assert_eq!(change(&v, "type_definition")["target"], "m::R");
}

#[test]
fn a_guard_can_change_what_it_accepts_without_changing_its_spelling() {
    let old = "const OK: bool = true; #[hax_lib::requires(!x || OK)] fn f(x: bool) -> bool { x }";
    let new = old.replace("true", "false");
    for flags in [&[][..], &["--function", "f", "--replay", "v1-01"]] {
        let v = report(old, &new, flags, 5);
        assert_eq!(v["review_required"], true);
        assert_eq!(v["status"], "review_required");
        let row = target(&v, "f");
        assert_eq!(row["inputs"], u64::from(flags.is_empty()));
        assert_eq!(row["filtered"], 1);
        assert!(row["witness"].is_null());
        let guard = &row["requires_difference"];
        assert_eq!(guard["input"]["x"], "true");
        assert_eq!(guard["replay"], "v1-01");
        assert_eq!(guard["old"], true);
        assert_eq!(guard["new"], false);
        let review = change(&v, "requires_acceptance");
        assert_eq!(review["before"], true);
        assert_eq!(review["after"], false);
    }
    let out = run(old, &new, &["--behavior"], 5);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("old=accepted new=rejected"), "{text}");
    assert!(text.contains("--replay v1-01"), "{text}");
    let same = report(&new, &new.replace("false", "1 > 2"), &[], 6);
    assert_eq!(same["changes"], json!([]));
    assert_eq!(same["behavior"]["requires_changed"], false);
    assert!(target(&same, "f")["requires_difference"].is_null());
}

#[test]
fn arc_aliases_are_part_of_the_observable_mutation() {
    let old = r#"
        use std::sync::{Arc, atomic::{AtomicBool, Ordering::SeqCst}};
        fn f(a: &mut Arc<AtomicBool>, b: &mut Arc<AtomicBool>) {
            *b = Arc::new(AtomicBool::new(a.load(SeqCst)));
        }
    "#;
    let new = old.replace("Arc::new(AtomicBool::new(a.load(SeqCst)))", "Arc::clone(a)");
    let v = report(old, &new, &[], 5);
    let w = &target(&v, "f")["witness"];
    assert_eq!(w["differences"], json!(["mutation"]), "{w}");
    assert_eq!(w["reproduced"], true);
    assert_eq!(w["new"]["after"]["a"], w["new"]["after"]["b"]);
    assert_ne!(w["old"]["after"]["a"], w["old"]["after"]["b"]);
    assert!(
        w["new"]["after"]["a"]
            .as_str()
            .unwrap()
            .starts_with("Arc#state1(")
    );
    assert!(
        w["old"]["after"]["b"]
            .as_str()
            .unwrap()
            .starts_with("Arc#state2(")
    );
    let same = report(&new, &new, &[], 6);
    assert_eq!(target(&same, "f")["status"], "tested");
}

#[test]
fn wildcard_imports_must_not_turn_generated_module_names_into_changes() {
    let code = r#"
        use std::any::*;
        use self::type_name as who;
        struct Tag;
        fn f(x: bool) -> &'static str { type_name::<Tag>() }
        fn value(x: bool) -> &'static str { type_name_of_val(&Tag) }
        fn renamed(x: bool) -> &'static str { who::<Tag>() }
        fn normal(x: bool) -> bool { x }
    "#;
    let v = report(code, code, &[], 8);
    assert_eq!(v["review_required"], false);
    for name in ["f", "value", "renamed"] {
        let row = target(&v, name);
        assert_eq!(row["status"], "skipped", "{row}");
        assert!(row["reason"].as_str().unwrap().contains("generated"));
        assert!(row["witness"].is_null());
    }
    assert_eq!(target(&v, "normal")["status"], "tested");
}

#[test]
fn static_writes_are_neither_a_pass_nor_evidence_of_disagreement() {
    let code = r#"
        use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
        static N: AtomicUsize = AtomicUsize::new(0);
        fn unchanged(x: bool) -> bool { N.fetch_add(1, SeqCst); x }
        fn hidden(x: bool) -> bool {
            static LOCAL: AtomicUsize = AtomicUsize::new(0);
            LOCAL.store(1, SeqCst);
            x
        }
        #[hax_lib::requires({ N.store(1, SeqCst); true })]
        fn guarded(x: bool) -> bool { std::process::exit(0) }
        #[hax_lib::requires(N.fetch_add(1, SeqCst) / 2 % 2 == 0)]
        fn delayed(x: bool) -> bool { std::process::exit(0) }
        fn read(x: bool) -> bool { N.load(SeqCst) == 0 && x }
        fn pure(x: bool) -> bool { x }
    "#;
    let v = report(code, code, &[], 8);
    for name in ["unchanged", "hidden", "guarded"] {
        let row = target(&v, name);
        assert_eq!(row["status"], "skipped", "{row}");
        assert!(row["reason"].as_str().unwrap().contains("static"));
        assert_eq!(row["inputs"], 0);
        assert_eq!(row["exhaustive"], false);
        assert!(row["witness"].is_null());
    }
    let delayed = target(&v, "delayed");
    assert_eq!(delayed["status"], "unstable");
    assert_eq!(delayed["witness"]["kind"], "unstable_requires");
    assert_eq!(delayed["inputs"], 0);
    for name in ["read", "pure"] {
        assert_eq!(target(&v, name)["status"], "tested");
        assert_eq!(target(&v, name)["inputs"], 2);
    }
    let repeated = report(
        code,
        code,
        &["--function", "unchanged", "--replay", "v1-01"],
        8,
    );
    assert_eq!(target(&repeated, "unchanged")["status"], "skipped");
}

#[test]
fn read_only_atomics_can_cover_more_than_the_isolated_inputs() {
    let code = r#"
        use std::sync::atomic::{AtomicU8, Ordering::SeqCst};
        static N: AtomicU8 = AtomicU8::new(0);
        fn f(x: u8) -> u8 { x ^ N.load(SeqCst) }
    "#;
    let v = report(code, code, &[], 6);
    let row = target(&v, "f");
    assert_eq!(row["status"], "tested", "{row}");
    assert_eq!(row["inputs"], 256);
    assert_eq!(row["attempts"], 256);
    assert_eq!(row["exhaustive"], true);

    let write = code.replace(
        "x ^ N.load(SeqCst)",
        "if x.wrapping_mul(7) == 13 { N.store(1, SeqCst); } x",
    );
    let v = report(&write, &write, &[], 8);
    let row = target(&v, "f");
    assert_eq!(row["status"], "skipped", "{row}");
    assert_eq!(row["exhaustive"], false);
    assert!(row["reason"].as_str().unwrap().contains("static"));
}

#[test]
fn signature_comparison_tracks_reexports_but_ignores_unrelated_definitions_and_bodies() {
    let old = "\u{feff}mod m { pub mod inner { pub type R = u8; } pub use self::inner::*; }
        use m::R as Alias;
        type R = u32;
        fn f(x: bool) -> Alias { 0 }";
    let args = ["--function", "f"];
    let incompatible = report(old, &old.replace("u8", "u16"), &args, 5);
    assert_eq!(target(&incompatible, "f")["status"], "skipped");
    let ty = change(&incompatible, "type_definition");
    assert_eq!(ty["target"], "m::inner::R");
    assert_eq!(ty["before"], "pub type R = u8;");
    let unrelated = report(old, &old.replace("u32", "u64"), &args, 6);
    assert_eq!(target(&unrelated, "f")["status"], "tested");
    let old =
        "mod m {pub type R = u8; pub fn value() -> R { 0 }} fn f(x: bool) -> m::R { m::value() }";
    let v = report(old, &old.replace("{ 0 }", "{ 1 }"), &args, 5);
    assert_eq!(target(&v, "f")["status"], "changed");
    assert_eq!(v["changes"], json!([]));
}

#[test]
fn resolved_types_can_disqualify_identically_printed_results() {
    let old = r#"
        struct T;
        trait Value { type R; }
        impl Value for T { type R = u8; }
        fn f(x: bool) -> <T as Value>::R { 0 }
        macro_rules! ty { () => { u8 }; }
        fn g(x: bool) -> ty!() { 0 }
    "#;
    let v = report(old, &old.replace("u8", "u16"), &[], 8);
    for name in ["f", "g"] {
        let row = target(&v, name);
        assert_eq!(row["status"], "skipped", "{row}");
        assert_eq!(row["inputs"], 0);
        assert!(row["reason"].as_str().unwrap().contains("return types"));
        assert!(row["witness"].is_null());
    }
}

#[test]
fn guard_and_body_changes_keep_separate_replay_inputs() {
    let old = r#"
        const OK: bool = true;
        #[hax_lib::requires(!x || OK)]
        fn f(x: bool) -> bool { if x { std::process::exit(0) } x }
    "#;
    let new = old.replace("true", "false").replace("} x }", "} !x }");
    let v = report(old, &new, &[], 5);
    let row = target(&v, "f");
    assert_eq!(row["status"], "changed");
    assert_eq!(row["witness"]["replay"], "v1-00");
    assert_eq!(row["requires_difference"]["replay"], "v1-01");
    assert_eq!(v["behavior"]["requires_changed"], true);
    let reverse = report(&new, old, &["--function", "f", "--replay", "v1-01"], 5);
    let diff = &target(&reverse, "f")["requires_difference"];
    assert_eq!(diff["old"], false);
    assert_eq!(diff["new"], true);
    assert_eq!(target(&reverse, "f")["inputs"], 0);
}

#[test]
fn equal_owner_counts_do_not_hide_which_allocations_are_shared() {
    let old = r#"
        use std::sync::Arc;
        fn graph(a: &mut Arc<bool>, b: &mut Arc<bool>, c: &mut Arc<bool>, d: &mut Arc<bool>) {
            *a = Arc::new(false);
            *b = Arc::new(false);
            *c = Arc::clone(a);
            *d = Arc::clone(b);
        }
        #[hax_lib::requires(**a == **b)]
        fn shared(a: &Arc<bool>, b: &Arc<bool>, c: &mut Arc<bool>) {
            *c = Arc::clone(a);
        }
        fn nested(a: &Option<Arc<bool>>, b: &Option<Arc<bool>>, c: &mut Arc<bool>) {
            if let (Some(x), Some(y)) = (a, b) {
                if **x == **y { *c = Arc::clone(x); }
            }
        }
        fn returned(a: &mut Arc<bool>) -> Arc<bool> { Arc::new(**a) }
        fn untouched(a: &mut Arc<bool>) -> Option<Arc<bool>> { None }
        fn kept(a: Arc<bool>, b: &mut Arc<bool>) { *b = Arc::new(*a); }
    "#;
    let new = old
        .replace("*c = Arc::clone(a)", "*c = Arc::clone(b)")
        .replace("*c = Arc::clone(x)", "*c = Arc::clone(y)")
        .replace("*d = Arc::clone(b)", "*d = Arc::clone(a)")
        .replace("Arc::new(**a)", "Arc::clone(a)")
        .replace("Arc::new(*a)", "a")
        .replace("{ None }", "{ Some(Arc::new(true)) }");
    let v = report(old, &new, &[], 5);
    let w = &target(&v, "graph")["witness"];
    assert_eq!(w["differences"], json!(["mutation"]), "{v}");
    assert_eq!(w["old"]["after"]["a"], w["old"]["after"]["c"]);
    assert_eq!(w["new"]["after"]["a"], w["new"]["after"]["d"]);
    let shared = &target(&v, "shared")["witness"];
    assert_eq!(shared["differences"], json!(["mutation"]), "{v}");
    assert_ne!(shared["old"]["after"]["c"], shared["new"]["after"]["c"]);
    let nested = &target(&v, "nested")["witness"];
    assert_eq!(nested["differences"], json!(["mutation"]), "{v}");
    assert_ne!(nested["old"]["after"]["c"], nested["new"]["after"]["c"]);
    assert_eq!(target(&v, "returned")["status"], "changed");
    let untouched = &target(&v, "untouched")["witness"];
    assert_eq!(untouched["differences"], json!(["return"]));
    assert_eq!(untouched["old"]["after"], untouched["new"]["after"]);
    let kept = &target(&v, "kept")["witness"];
    assert_eq!(kept["differences"], json!(["mutation"]));
    assert_eq!(kept["input"]["called as"], "kept(a.clone(), &mut b)");
}
