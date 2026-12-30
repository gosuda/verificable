//! Run the CLI in separate processes with a private cache outside the project.
use serde_json::Value;
use std::{fs, path::PathBuf, process::Command};
use verificable::Workspace;

struct Project {
    root: Workspace,
    dir: PathBuf,
}

impl Project {
    fn new() -> Self {
        let root = Workspace::create(None).unwrap();
        let dir = root.dir().join("project");
        fs::create_dir(&dir).unwrap();
        Self { root, dir }
    }

    fn run(&self, args: &[&str], code: i32) -> Value {
        let output = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
            .current_dir(&self.dir)
            .env(
                "VERIFICABLE_INCREMENTAL_DIR",
                self.root.dir().join("results"),
            )
            .args(["verificable", "test", "--json", "--verbose"])
            .args(args)
            .output()
            .unwrap();
        assert_eq!(output.status.code(), Some(code), "{output:?}");
        let v: Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(v["exit_code"], code, "{v}");
        assert_eq!(v["verified"], false);
        if v["incremental"]["executed"] == 0 && v["incremental"]["bypassed"] == 0 {
            assert!(!String::from_utf8_lossy(&output.stderr).contains("[test-build]"));
        }
        v
    }

    fn file(&self, source: &str, args: &[&str], code: i32) -> Value {
        fs::write(self.dir.join("input.rs"), source).unwrap();
        let mut flags = vec!["--incremental"];
        flags.extend(args);
        flags.push("input.rs");
        self.run(&flags, code)
    }
}

fn unit<'a>(v: &'a Value, name: &str) -> &'a Value {
    let units = v["incremental"]["units"].as_array().unwrap();
    &units
        .iter()
        .find(|u| u["method"] == "pbt" && u["name"] == name)
        .unwrap_or_else(|| panic!("no PBT unit for {name}: {v}"))["status"]
}

#[test]
fn a_same_length_edit_invalidates_the_transitive_callers_only() {
    let p = Project::new();
    let source = r"fn base(x: i8) -> i8 { x.wrapping_add(1) }
fn via(x: i8) -> i8 { base(x) }
#[hax_lib::requires(x != 0)]
#[hax_lib::ensures(|r| r == x.wrapping_add(1))]
fn check(x: i8) -> i8 { via(x) }
fn other(x: i8) -> i8 { x }";
    let cold = p.file(source, &[], 6);
    assert_eq!(cold["incremental"]["executed"], 4);
    let warm = p.file(source, &[], 6);
    assert_eq!(warm["incremental"]["reused"], 4);
    assert_eq!(warm["targets"], cold["targets"]);
    assert_eq!(warm["targets"][2]["generation"], "filter");
    assert_eq!(warm["targets"][2]["methods"][0]["inputs"], 255);
    let changed = source.replacen("add(1)", "add(2)", 1);
    let failure = p.file(&changed, &[], 7);
    assert_eq!(failure["incremental"]["executed"], 3);
    assert_eq!(unit(&failure, "other"), "reused");
    assert_eq!(failure["targets"][2]["failure"]["kind"], "ensures_violated");
    let again = p.file(&changed, &[], 7);
    assert_eq!(unit(&again, "check"), "executed");
    assert_eq!(again["incremental"]["reused"], 3);

    let requires = source.replace("x != 0", "x == 0");
    let result = p.file(&requires, &[], 6);
    assert_eq!(unit(&result, "check"), "executed");
    assert_eq!(result["targets"][2]["methods"][0]["inputs"], 1);
    let ensures = requires.replace("r == x", "r != x");
    assert_eq!(unit(&p.file(&ensures, &[], 7), "check"), "executed");
}

#[test]
fn unresolved_raw_names_cannot_hide_a_helper_change() {
    let p = Project::new();
    let source = r"fn r#base(x: i8) -> i8 { x.wrapping_add(1) }
#[hax_lib::ensures(|r| r == x.wrapping_add(1))]
fn check(x: i8) -> i8 { base(x) }";
    p.file(source, &[], 6);
    let changed = source.replacen("add(1)", "add(2)", 1);
    let result = p.file(&changed, &[], 7);
    assert_eq!(unit(&result, "check"), "bypassed");
    assert_eq!(result["targets"][1]["failure"]["kind"], "ensures_violated");
}

#[test]
fn sampling_keeps_its_own_literal_hints_and_current_source_positions() {
    let p = Project::new();
    // Drawing the other function's literal would reject an extra input.
    let source = r"fn spare(x: i32) -> i32 { x.wrapping_add(123456) }
#[hax_lib::requires(x >= 100000 && x != 123000i32.wrapping_add(456))]
#[hax_lib::ensures(|r| r == x)]
fn signed(x: i32) -> i32 { x }";
    let cold = p.file(source, &["--cases", "24"], 6);
    let ordinary = p.run(&["--function", "signed", "--cases", "24", "input.rs"], 6);
    assert_eq!(ordinary["incremental"]["mode"], "reuse");
    assert_eq!(ordinary["targets"][0], cold["targets"][1]);
    let edited = source.replace("123456", "654321\n");
    let warm = p.file(&edited, &["--cases", "24"], 6);
    assert_eq!(unit(&warm, "signed"), "reused");
    assert_eq!(unit(&warm, "spare"), "executed");
    assert_eq!(warm["targets"][1]["line"], 3);
    assert_eq!(warm["targets"][1]["methods"], cold["targets"][1]["methods"]);
    assert_eq!(warm["targets"][1]["generation"], "partial");
    let refresh = p.run(&["--fresh", "--cases", "24", "input.rs"], 6);
    assert_eq!(refresh["incremental"]["mode"], "refresh");
    assert_eq!(refresh["incremental"]["executed"], 2);
    assert_eq!(refresh["targets"], warm["targets"]);
}

#[test]
fn concrete_calls_and_run_controls_are_distinct() {
    let p = Project::new();
    let source = "#[hax_lib::ensures(|r| r == x && std::mem::size_of::<T>() == 1)] fn id<T: Copy + Eq>(x: T) -> T { x }";
    let name = "id::<i8>";
    let run = |args: &[&str]| p.file(source, &[&["--function", name][..], args].concat(), 6);
    assert_eq!(unit(&run(&[]), name), "executed");
    assert_eq!(unit(&run(&[]), name), "reused");
    for args in [
        ["--cases", "12"],
        ["--miri-cases", "12"],
        ["--seed", "1"],
        ["--edition", "2021"],
    ] {
        assert_eq!(unit(&run(&args), name), "executed", "{args:?}");
    }
    let different = p.file(source, &["--function", "id::<bool>"], 6);
    assert_eq!(unit(&different, "id::<bool>"), "executed");
    assert_eq!(different["targets"][0]["methods"][0]["inputs"], 2);
    let wide = p.file(source, &["--function", "id::<i32>"], 7);
    assert_eq!(unit(&wide, "id::<i32>"), "executed");
    assert_eq!(unit(&run(&["--no-cache"]), name), "bypassed");
    assert_eq!(unit(&run(&["--keep", "kept"]), name), "bypassed");
    assert!(p.dir.join("kept/direct/src/main.rs").is_file());
}

#[test]
fn explicit_sampling_does_not_satisfy_a_proof_requirement() {
    let p = Project::new();
    let source = "fn half(x: u8) -> u8 { x / 2 }";
    let args = ["--pbt", "--function", "half"];
    p.file(source, &args, 6);
    assert_eq!(unit(&p.file(source, &args, 6), "half"), "reused");
    let proof = p.file(source, &["--function", "half"], 8);
    assert_eq!(proof["targets"][0]["status"], "proof_required");
    assert!(
        proof["targets"][0]["methods"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}

#[test]
fn ambient_observations_and_incomplete_runs_never_satisfy_a_lookup() {
    let p = Project::new();
    let source = r"fn pid() -> u32 { std::process::id() }
fn caller(x: i8) -> u32 { pid() }
#[hax_lib::ensures(|_| std::process::id() != 0)]
fn contract(x: i8) -> i8 { x }
#[hax_lib::requires(x != x)]
fn none(x: i8) -> i8 { x }
fn pass(x: i8) -> i8 { x }";
    p.file(source, &[], 8);
    let next = p.file(source, &[], 8);
    for name in ["pid", "caller", "contract"] {
        assert_eq!(unit(&next, name), "bypassed");
    }
    assert_eq!(unit(&next, "none"), "executed");
    assert_eq!(unit(&next, "pass"), "reused");
    let replay = p.file(source, &["--function", "pass", "--replay", "v1-00"], 8);
    assert_eq!(unit(&replay, "pass"), "bypassed");
    assert_eq!(replay["targets"][0]["methods"][0]["status"], "missing");
}

#[test]
fn project_analysis_and_mixed_proof_still_run_after_a_hit() {
    let p = Project::new();
    fs::write(
        p.dir.join("Cargo.toml"),
        "[package]\nname='sample'\nversion='0.1.0'\nedition='2018'\n[lib]\npath='lib.rs'\n",
    )
    .unwrap();
    fs::write(
        p.dir.join("lib.rs"),
        "pub fn half(n: u8) -> u8 { n / 2 }\npub fn signed(x: i8) -> i8 { x }",
    )
    .unwrap();
    let args = ["--incremental", "--prove"];
    let cold = p.run(&args, 2);
    assert_eq!(unit(&cold, "signed"), "executed");
    let warm = p.run(&args, 2);
    assert_eq!(unit(&warm, "signed"), "reused");
    assert_eq!(warm["files"], cold["files"]);
    let file = &warm["files"][0];
    assert_eq!(file["file_verified"], false);
    assert_eq!(file["targets"][0]["status"], "proof_required");
    assert_eq!(file["targets"][1]["status"], "tested");
    fs::write(p.dir.join("lib.rs"), "pub fn signed(x: i8) -> i8 {").unwrap();
    assert!(
        p.run(&args, 2)["files"][0]["targets"]
            .as_array()
            .unwrap()
            .is_empty()
    );
}
