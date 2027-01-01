//! A scan explains one confirmed panicking input without reporting source text.
use serde_json::{Value, json};
use std::{fs, process::Command};

fn check(condition: &str) -> String {
    format!(
        "\u{feff}// 한글 위치\r\n\
         #[hax_lib::requires({condition})]\r\n\
         #[hax_lib::ensures(|r| r == x)]\r\n\
         pub fn check(x: u8) -> u8 {{ x }}\r\n"
    )
}

fn scan(source: &str, args: &[&str], code: i32) -> (String, String) {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("private-input.rs");
    fs::write(&path, source).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args(["verificable", "scan"])
        .args(args)
        .arg(&path)
        .env("PATH", "")
        .output()
        .unwrap();
    let stdout = String::from_utf8(out.stdout).unwrap();
    let stderr = String::from_utf8(out.stderr).unwrap();
    assert_eq!(out.status.code(), Some(code), "{stdout}\n{stderr}");
    assert_eq!(fs::read_to_string(&path).unwrap(), source);
    for output in [&stdout, &stderr] {
        for private in [
            "private-input.rs",
            "한글",
            "x + 1",
            "1 / (255 - x)",
            "hax_lib::requires",
        ] {
            assert!(!output.contains(private), "{output}");
        }
        assert!(!output.contains(&*dir.path().to_string_lossy()), "{output}");
    }
    (stdout, stderr)
}

fn report(source: &str, code: i32) -> Value {
    let (stdout, _) = scan(source, &["--json"], code);
    let value: Value = serde_json::from_str(&stdout).unwrap();
    assert_eq!(value["verified"], false);
    assert_eq!(value["status"], "scan");
    value
}

#[test]
fn first_reached_fault_uses_original_utf8_offsets_even_for_identical_arms() {
    for (condition, operation, kind, start, end, expression) in [
        (
            "x < 255 || (x + 1 > 0 || 1 / (255 - x) == 1)",
            "add",
            "overflow",
            53,
            58,
            "x + 1",
        ),
        (
            "x < 255 || (1 / (255 - x) == 1 || x + 1 > 0)",
            "div",
            "division_by_zero",
            53,
            66,
            "1 / (255 - x)",
        ),
        (
            "x < 255 || (if x == 255 { x + 1 > 0 } else { x + 1 > 0 })",
            "add",
            "overflow",
            67,
            72,
            "x + 1",
        ),
        (
            "x < 255 || (if x != 255 { x + 1 > 0 } else { x + 1 > 0 })",
            "add",
            "overflow",
            86,
            91,
            "x + 1",
        ),
    ] {
        let source = check(condition);
        assert_eq!(&source[start..end], expression);
        let result = report(&source, 2);
        assert_eq!(result["targets"][0]["start"], 21);
        let pre = &result["targets"][0]["precondition"];
        assert_eq!(pre["status"], "panics");
        assert_eq!(pre["panics_on"], json!([{"name":"x", "value":"255"}]));
        assert_eq!(pre["satisfiable"], true);
        assert_eq!(
            pre["panic"],
            json!({
                "operation":operation, "kind":kind, "range":{"start":start, "end":end}
            })
        );
        let (_, text) = scan(&source, &[], 2);
        let detail = format!("operation={operation} kind={kind} bytes={start}..{end}");
        assert_eq!(text.matches("operation=").count(), 1, "{text}");
        assert!(text.contains(&detail), "{text}");
        assert_eq!(text.matches("x=255").count(), 1, "{text}");
    }
}

#[test]
fn guards_skip_both_potential_faults() {
    for condition in [
        "x < 255 && (x + 1 > 0 || 1 / (255 - x) == 1)",
        "x < 255 && (1 / (255 - x) == 1 || x + 1 > 0)",
    ] {
        let source = check(condition);
        let result = report(&source, 0);
        assert_eq!(
            result["targets"][0]["precondition"],
            json!({
                "status":"witness", "inputs":[{"name":"x", "value":"0"}]
            })
        );
        let (_, text) = scan(&source, &[], 0);
        assert!(!text.contains("operation="), "{text}");
    }
}

fn expression<'a>(source: &'a str, panic: &Value) -> &'a str {
    let range = &panic["range"];
    let offset = |key: &str| range[key].as_u64().unwrap() as usize;
    &source[offset("start")..offset("end")]
}

#[test]
fn operands_fail_before_the_containing_expression_in_left_to_right_order() {
    for (condition, operation, kind, site) in [
        ("1 / (x - 1) == 0", "sub", "overflow", "x - 1"),
        ("x - 1 == 1 / x", "sub", "overflow", "x - 1"),
        ("1 / x == x - 1", "div", "division_by_zero", "1 / x"),
        ("(x + 1) / (255 - x) == 0", "add", "overflow", "x + 1"),
        (
            "x % (x - x) == 0",
            "rem",
            "remainder_by_zero",
            "x % (x - x)",
        ),
        (
            "(0 - 2147483647 - 1) / (0 - 1) == 0",
            "div",
            "overflow",
            "(0 - 2147483647 - 1) / (0 - 1)",
        ),
        (
            "(0 - 2147483647 - 1) % (0 - 1) == 0",
            "rem",
            "overflow",
            "(0 - 2147483647 - 1) % (0 - 1)",
        ),
        (
            "x == 0 || 10 / x > 0 || x % 0 == 0",
            "rem",
            "remainder_by_zero",
            "x % 0",
        ),
        // The broad interval suggests an overflow first. Only its upper
        // endpoint actually fails and that input skips the addition.
        (
            "x < 255 && x + 1 > 0 || 1 / (255 - x) == 1",
            "div",
            "division_by_zero",
            "1 / (255 - x)",
        ),
        (
            "x < 255 || ((x /* 한글 */\r\n + 1)) > 0",
            "add",
            "overflow",
            "x /* 한글 */\r\n + 1",
        ),
    ] {
        let source = check(condition);
        let result = report(&source, 2);
        let panic = &result["targets"][0]["precondition"]["panic"];
        assert_eq!(panic["operation"], operation, "{result}");
        assert_eq!(panic["kind"], kind, "{result}");
        assert_eq!(expression(&source, panic), site);
    }
}

#[test]
fn explaining_one_panic_does_not_change_the_search_for_a_solution() {
    for (ty, x, satisfiable) in [("u8", "128", Some(false)), ("u32", "2147483648", None)] {
        let source = check("x * 2 == 7").replace("u8", ty);
        let result = report(&source, 2);
        let pre = &result["targets"][0]["precondition"];
        assert_eq!(pre["status"], "panics");
        assert_eq!(pre.get("satisfiable"), Some(&json!(satisfiable)));
        assert_eq!(pre["panics_on"], json!([{"name":"x", "value":x}]));
        assert_eq!(pre["panic"]["operation"], "mul");
        assert_eq!(expression(&source, &pre["panic"]), "x * 2");
        // Existing callers can still exhaustively match the public variant.
        let inventory = verificable::scan(&source, None).unwrap();
        let verificable::Precondition::Panics {
            inputs,
            satisfiable: actual,
        } = &inventory.targets[0].precondition
        else {
            panic!("{inventory:?}")
        };
        assert_eq!(inputs[0].1, x);
        assert_eq!(*actual, satisfiable);
    }
}

#[test]
fn no_location_for_an_unconfirmed_fault_or_inconsistent_context() {
    let deep = format!("{}x + 1 > 0", "!".repeat(33));
    // Losing the correlation across the guard makes some boxes appear
    // unsafe, but bisection never finds an actual failing input.
    let wide = check("x != y || x - y == 0")
        .replace("x: u8", "x: u32, y: u32")
        .replace("-> u8", "-> u32");
    for (source, status) in [
        (check(&deep), "unknown"),
        (wide, "unknown"),
        (
            check("x <= 127 && x * 2 == 7").replace("u8", "u32"),
            "unknown",
        ),
        (check("x < 256 && x + 1 > 0"), "unknown"),
        (check("{ let y = x; y + 1 > 0 }"), "unknown"),
        (
            check("x + 1 > 0").replace("// 한글 위치", "type u8 = u16;"),
            "unknown",
        ),
        (check("false && x + 1 > 0"), "impossible"),
    ] {
        let result = report(&source, 2);
        let pre = &result["targets"][0]["precondition"];
        assert_eq!(pre["status"], status, "{result}");
        assert!(pre.get("panic").is_none() && pre.get("panics_on").is_none());
        let (_, text) = scan(&source, &[], 2);
        assert!(!text.contains("operation="), "{text}");
    }
}

#[test]
fn method_witnesses_refer_to_original_fields_and_selected_targets_only() {
    let source = "\u{feff}// 한글\r\n\
        struct r#Balance { active: bool, amount: u8 }
        #[hax_lib::attributes]
        impl Balance {
            #[hax_lib::requires(!self.active || self.amount + verificable_field1 > 0)]
            #[hax_lib::ensures(|r| r == self.amount)]
            fn read(&self, verificable_field1: u8) -> u8 { self.amount }
        }
        enum Choice { A, B(u16) }
        struct Entry { choice: Choice, floor: u8, enabled: bool }
        #[hax_lib::attributes]
        impl Entry {
            #[hax_lib::requires(self.enabled || self.floor + 1 > 0)]
            #[hax_lib::ensures(|r| r == self.floor)]
            fn get(&self) -> u8 { self.floor }
        }
        #[hax_lib::requires(true)] #[hax_lib::ensures(|r| r == x)]
        fn sibling(x: u8) -> u8 { x }";
    let result = report(source, 2);
    for (index, site) in ["self.amount + verificable_field1", "self.floor + 1"]
        .iter()
        .enumerate()
    {
        let pre = &result["targets"][index]["precondition"];
        assert_eq!(pre["status"], "panics", "{result}");
        assert_eq!(expression(source, &pre["panic"]), *site);
    }
    assert_eq!(result["targets"][2]["precondition"]["status"], "witness");
    for name in ["Entry::get", "sibling"] {
        let (stdout, _) = scan(source, &["--json", "--function", name], 2);
        let selected: Value = serde_json::from_str(&stdout).unwrap();
        assert_eq!(selected["targets"].as_array().unwrap().len(), 1);
        let index = if name == "sibling" { 2 } else { 1 };
        assert_eq!(selected["targets"][0], result["targets"][index]);
        assert_eq!(
            selected["targets"][0]["precondition"]
                .get("panic")
                .is_some(),
            index == 1
        );
    }
}

#[test]
fn projected_field_tokens_do_not_hide_a_confirmed_fault_or_extend_the_search() {
    // Each three-token field access becomes a single scalar parameter. Only
    // the first wrapper fits the precondition checker's 256-token budget.
    for (reads, status) in [(13, "panics"), (22, "unknown")] {
        let group = vec!["self.enabled"; reads].join(" || ");
        let guard = format!("({group}) || ").repeat(4);
        let source = format!(
            "struct Balance {{ enabled: bool, amount: u8 }}
             #[hax_lib::attributes]
             impl Balance {{
                 #[hax_lib::requires({guard}self.amount + 1 > 0)]
                 #[hax_lib::ensures(|r| r == self.amount)]
                 fn read(&self) -> u8 {{ self.amount }}
             }}"
        );
        let result = report(&source, 2);
        let pre = &result["targets"][0]["precondition"];
        assert_eq!(pre["status"], status, "{result}");
        if status == "panics" {
            assert_eq!(pre["panic"]["operation"], "add");
            assert_eq!(expression(&source, &pre["panic"]), "self.amount + 1");
        } else {
            assert!(pre.get("panic").is_none());
        }
    }
}
