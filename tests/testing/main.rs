//! `cargo verificable test` on functions outside the proof language. These
//! tests build and run small programs, but never need hax or Lean.
use serde_json::Value;
use std::{
    fs,
    io::Write,
    path::Path,
    process::{Command, Output, Stdio},
};
use verificable::testing::{Method, MethodStatus, Pin, Status, Tester};

mod asynchronous;
mod dst;
mod edition;
mod generation;
mod generic;
mod limits;
mod objects;
mod project;
mod proofs;
mod refusals;
mod tokio_generic;
mod tokio_pbt;
mod unsafe_code;

fn command(args: &[&str]) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    command.args(["verificable", "test"]).args(args);
    command
}

fn run(command: &mut Command, source: &str) -> Output {
    let mut child = command
        .arg("-")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let written = child.stdin.take().unwrap().write_all(source.as_bytes());
    // An invalid request ends the command before it reads the source.
    if let Err(error) = written {
        assert_eq!(error.kind(), std::io::ErrorKind::BrokenPipe, "{error}");
    }
    child.wait_with_output().unwrap()
}

/// The exit code in the process and in the JSON must be the same.
fn json(command: &mut Command, source: &str) -> Value {
    let output = run(command.arg("--json"), source);
    let value: Value =
        serde_json::from_slice(&output.stdout).unwrap_or_else(|e| panic!("{e}: {output:?}"));
    assert_eq!(
        value["exit_code"],
        output.status.code().unwrap(),
        "{output:?}"
    );
    assert_eq!(value["verified"], value["exit_code"] == 0, "{value}");
    value
}

fn target<'a>(value: &'a Value, name: &str) -> &'a Value {
    let targets = value["targets"].as_array().unwrap();
    targets
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("no {name} in {value}"))
}

/// Without any tool on PATH, a result proves that nothing was built or run.
fn planned(source: &str) -> Value {
    json(command(&[]).env("PATH", ""), source)
}

const GOOD: &str = r"
#[hax_lib::requires(data.len() <= 4096)]
#[hax_lib::ensures(|r| r <= data.len()
    && data[..r].iter().all(|b| *b == b' ')
    && (r == data.len() || data[r] != b' '))]
pub fn skip_spaces(data: &[u8]) -> usize {
    let mut i = 0;
    while i < data.len() && data[i] == b' ' {
        i += 1;
    }
    i
}

#[hax_lib::requires(items.windows(2).all(|w| w[0] <= w[1]))]
#[hax_lib::ensures(|_| future(items).len() == items.len() + 1
    && future(items).windows(2).all(|w| w[0] <= w[1]))]
pub fn insert(items: &mut Vec<u32>, value: u32) {
    let mut i = 0;
    while i < items.len() && items[i] < value {
        i += 1;
    }
    items.insert(i, value);
}

#[hax_lib::ensures(|n| u32::from(n) == bits.count_ones())]
pub fn ones(bits: u8) -> u8 {
    (0..8).fold(0, |n, i| { for _ in 0..0 {} n + (bits >> i & 1) })
}

#[derive(Clone, Debug, PartialEq)]
pub enum Op { Push(u8), Pop, Set { at: usize, to: i32 } }
pub struct Stack { items: Vec<u8> }

#[hax_lib::attributes]
impl Stack {
    #[hax_lib::ensures(|n| n <= ops.len() && future(self).items.len() <= self.items.len() + ops.len())]
    pub fn apply(&mut self, ops: &[Op]) -> usize {
        let mut done = 0;
        for op in ops {
            match op {
                Op::Push(b) => self.items.push(*b),
                Op::Pop => { if self.items.pop().is_none() { continue } }
                Op::Set { at, to } => match self.items.get_mut(*at) {
                    Some(slot) => *slot = *to as u8,
                    None => continue,
                },
            }
            done += 1;
        }
        done
    }
}
";

#[test]
fn correct_loops_are_tested_and_never_called_verified() {
    let value = json(&mut command(&["--cases", "300", "--seed", "7"]), GOOD);
    assert_eq!(value["status"], "tested", "{value}");
    assert_eq!(value["exit_code"], 6);
    assert_eq!(value["file_verified"], false);
    assert_eq!(value["seed"], 7);
    for name in ["skip_spaces", "insert", "ones", "Stack::apply"] {
        let target = target(&value, name);
        assert_eq!(target["status"], "tested", "{target}");
        assert_eq!(target["classes"], serde_json::json!(["loop"]));
        assert_eq!(target["property"], "contracts");
        assert_eq!(target["missing"], serde_json::json!([]));
        assert_eq!(target["methods"][0]["name"], "pbt");
        assert!(target["failure"].is_null());
    }
    // One u8 has 256 values. All of them ran, although 300 were required.
    let ones = &target(&value, "ones")["methods"][0];
    assert_eq!(
        (&ones["inputs"], &ones["exhaustive"]),
        (&256.into(), &true.into())
    );
    let insert = &target(&value, "insert")["methods"][0];
    assert_eq!(insert["inputs"], 300);
    assert!(insert["filtered"].as_u64() > Some(0), "{insert}");
    assert_eq!(insert["exhaustive"], false);
}

const BAD: &str = r"
#[hax_lib::ensures(|r| r == (data.windows(17).any(|w| w.iter().all(|b| *b == w[0]))))]
pub fn long_run(data: &[u8]) -> bool {
    let mut run = 1;
    for i in 1..data.len() {
        run = if data[i] == data[i - 1] { run + 1 } else { 1 };
        if run > 17 { return true; }
    }
    false
}

pub fn sum(data: &[u32]) -> u32 {
    let mut total = 0;
    for n in data { total += n; }
    total
}

#[hax_lib::requires(data[0] > 1)]
pub fn bad_requires(data: &[u8]) -> usize { let mut n = 0; for _ in data { n += 1 } n }

#[hax_lib::ensures(|r| data[r] > 1)]
pub fn bad_ensures(data: &[u8]) -> usize { let mut n = 0; for _ in data { n += 1 } n }

pub fn quits(data: &[u8]) { for b in data { if *b == 9 { std::process::exit(0) } } }

pub fn deep(n: u32) -> u32 {
    let mut total = 0;
    for _ in 0..1 { if n > 1_000_000 { total = deep(n) + 1 } }
    total
}

pub fn passes(data: &[u8]) { for _ in data {} }
";

#[test]
fn defects_are_reported_with_a_minimal_input_that_replays() {
    let value = json(&mut command(&["--cases", "2000"]), BAD);
    assert_eq!(
        (&value["status"], &value["exit_code"]),
        (&"failed".into(), &7.into())
    );
    let failure = |name: &str| {
        let target = target(&value, name);
        assert_eq!(target["status"], "failed", "{target}");
        assert_eq!(target["methods"][0]["status"], "failed");
        assert!(target["methods"][0]["inputs"].as_u64() > Some(0));
        target["failure"].clone()
    };
    let run = failure("long_run");
    assert_eq!(run["kind"], "ensures_violated");
    assert_eq!(run["result"], "false");
    assert_eq!(run["shrunk"], true);
    let input = run["input"]["data"].as_str().unwrap();
    assert!(input.ends_with("; 17]"), "{run}");

    let sum = failure("sum");
    assert_eq!(sum["kind"], "function_panicked");
    assert_eq!(sum["message"], "attempt to add with overflow (line 14)");
    // The contract, not the function, is at fault here.
    let requires = failure("bad_requires");
    assert_eq!(
        (&requires["kind"], &requires["input"]["data"]),
        (&"requires_panicked".into(), &"[]".into())
    );
    let ensures = failure("bad_ensures");
    assert_eq!(
        (&ensures["kind"], &ensures["result"]),
        (&"ensures_panicked".into(), &"0".into())
    );
    // A clean exit in the middle of a run is not a pass.
    let quits = failure("quits");
    assert_eq!(
        (&quits["kind"], &quits["input"]["data"]),
        (&"crashed".into(), &"[9]".into())
    );
    let deep = failure("deep");
    assert_eq!(
        (&deep["kind"], &deep["input"]["n"]),
        (&"crashed".into(), &"1000001".into())
    );
    // One failing function does not hide the others.
    assert_eq!(target(&value, "passes")["status"], "tested");

    let token = run["replay"].as_str().unwrap();
    let replay = ["--function", "long_run", "--replay", token];
    let again = json(&mut command(&replay), BAD);
    assert_eq!(again["exit_code"], 7);
    let failure = &target(&again, "long_run")["failure"];
    assert_eq!(
        (&failure["input"], &failure["replay"]),
        (&run["input"], &run["replay"])
    );
    // After a fix, one passing input does not mean that the function is tested.
    let fixed = json(&mut command(&replay), &BAD.replace("run > 17", "run >= 17"));
    assert_eq!(
        (&fixed["status"], &fixed["exit_code"]),
        (&"incomplete".into(), &8.into())
    );
    assert_eq!(
        target(&fixed, "long_run")["missing"],
        serde_json::json!(["pbt"])
    );
}

#[test]
fn text_output_shows_the_input_the_seed_and_a_replay_command() {
    let output = run(&mut command(&["--function", "sum"]), BAD);
    assert_eq!(output.status.code(), Some(7));
    let text = String::from_utf8(output.stdout).unwrap();
    for part in [
        "failed sum line=12 class=loop property=panic_freedom requires=false max_length=300\n  pbt failed inputs=",
        "  failure function_panicked method=pbt\n    data = [",
        "    message: attempt to add with overflow (line 14)\n",
        "    replay: cargo verificable test --function sum --replay v1-",
        "seed=0 edition=2024 scope=function: 1 with a failing input\n",
    ] {
        assert!(text.contains(part), "{part:?} is missing in\n{text}");
    }
    assert!(!text.contains("verified"), "{text}");
}

#[test]
fn filtered_inputs_never_count_as_tested() {
    let source = r"
#[hax_lib::requires(data.len() > 1_000_000)]
pub fn none(data: &[u8]) { for _ in data {} }
#[hax_lib::requires(a == 1_234_567 && b == 7_654_321)]
pub fn one(a: u64, b: u64) -> u64 { let mut n = 0; for _ in 0..3 { n += a % 3 + b % 5 } n }
#[hax_lib::requires(a > b && b > a)]
pub fn contradiction(a: u8, b: u8) { for _ in a..b {} }
#[hax_lib::requires(a == 200)]
pub fn single(a: u8) { for _ in 0..a {} }
";
    let value = json(&mut command(&["--cases", "50"]), source);
    assert_eq!(
        (&value["status"], &value["exit_code"]),
        (&"incomplete".into(), &8.into()),
        "{value}"
    );
    let method = |name: &str| target(&value, name)["methods"][0].clone();
    for (name, inputs) in [("none", 0), ("one", 1), ("contradiction", 0)] {
        assert_eq!(target(&value, name)["status"], "incomplete");
        assert_eq!(target(&value, name)["missing"], serde_json::json!(["pbt"]));
        let method = method(name);
        assert_eq!(method["status"], "missing");
        assert!(method["inputs"].as_u64().unwrap() <= inputs, "{method}");
        assert!(method["filtered"].as_u64() > Some(100), "{method}");
        assert!(method["reason"].is_string());
    }
    let contradiction = method("contradiction");
    assert_eq!(
        (&contradiction["filtered"], &contradiction["exhaustive"]),
        (&65_536.into(), &true.into())
    );
    // One constructed pair is still only one input. The larger type was
    // not enumerated, even though its bounds specify a single pair.
    let one = method("one");
    assert_eq!(target(&value, "one")["generation"], "direct");
    assert_eq!(one["inputs"], 1);
    assert_eq!(one["attempts"], 50 * 20);
    assert!(one["duplicates"].as_u64().unwrap() > 0);
    assert_eq!(one["exhaustive"], false);
    // The only allowed input ran. No more exist.
    assert_eq!(target(&value, "single")["status"], "tested");
    assert_eq!(target(&value, "single")["generation"], "filter");
    assert_eq!(method("single")["attempts"], 256);
    assert_eq!(method("single")["guided"], 0);
    assert_eq!(method("single")["inputs"], 1);
}

const SLOW: &str = r"
pub fn fails(data: &[u8]) { for b in data { assert!(*b < 9) } }
pub fn stuck(a: u8) { let mut x = a; while x == 200 { x = std::hint::black_box(x) } }
pub fn later(data: &[u8]) { for _ in data {} }
";

#[test]
fn a_slow_input_is_named_and_the_other_functions_still_run() {
    let value = json(&mut command(&["--cases", "100"]), SLOW);
    assert_eq!(
        (&value["status"], &value["exit_code"]),
        (&"failed".into(), &7.into())
    );
    assert_eq!(target(&value, "fails")["failure"]["input"]["data"], "[9]");
    let stuck = target(&value, "stuck");
    assert_eq!(
        (&stuck["status"], &stuck["missing"]),
        (&"failed".into(), &serde_json::json!([]))
    );
    assert_eq!(
        (&stuck["failure"]["kind"], &stuck["failure"]["input"]["a"]),
        (&"timed_out".into(), &"200".into())
    );
    assert_eq!(stuck["failure"]["reproduced"], true, "{stuck}");
    assert_eq!(stuck["methods"][0]["inputs"], 200);
    assert_eq!(target(&value, "later")["status"], "tested");
}

#[test]
fn running_out_of_time_keeps_earlier_failures() {
    let source = r"
pub fn fails(data: &[u8]) { for b in data { assert!(*b < 9) } }
pub fn endless(data: &[u8]) { for _ in 0..1 { std::thread::sleep(std::time::Duration::from_millis(50)) } }
pub fn later(data: &[u8]) { for _ in data {} }
";
    // The second function never finishes. Allow more time if a busy computer
    // did not even start it.
    let value = ["12", "60", "300"]
        .into_iter()
        .map(|limit| {
            json(
                &mut command(&["--cases", "1000000", "--timeout", limit]),
                source,
            )
        })
        .find(|value| target(value, "endless")["methods"][0]["inputs"].as_u64() > Some(0))
        .expect("inputs for the second function");
    assert_eq!(
        (&value["status"], &value["exit_code"]),
        (&"timeout".into(), &124.into())
    );
    assert_eq!(
        (&value["error"]["kind"], &value["error"]["stage"]),
        (&"timeout".into(), &"test".into())
    );
    let fails = target(&value, "fails");
    assert_eq!(fails["failure"]["input"]["data"], "[9]");
    assert!(
        fails["failure"]["replay"]
            .as_str()
            .unwrap()
            .starts_with("v1-")
    );
    let endless = target(&value, "endless");
    assert_eq!(
        (&endless["status"], &endless["missing"]),
        (&"timeout".into(), &serde_json::json!(["pbt"]))
    );
    let later = target(&value, "later");
    assert_eq!(
        (&later["status"], &later["missing"]),
        (&"incomplete".into(), &serde_json::json!(["pbt"]))
    );
}

#[test]
fn a_missing_cargo_is_a_tool_error_and_not_a_pass() {
    let value = json(command(&[]).env("PATH", ""), GOOD);
    assert_eq!(
        (&value["status"], &value["exit_code"]),
        (&"tool_error".into(), &3.into()),
        "{value}"
    );
    assert_eq!(
        (&value["error"]["kind"], &value["error"]["stage"]),
        (&"launch".into(), &"dependencies".into())
    );
    for target in value["targets"].as_array().unwrap() {
        assert_eq!(
            (&target["status"], &target["missing"]),
            (&"incomplete".into(), &serde_json::json!(["pbt"]))
        );
    }
}

const ADD: &str = "pub fn add(data: &[u8]) -> u8 { let mut n = 0u8; for b in data { n += *b } n }";

fn user_cargo_home() -> std::path::PathBuf {
    std::env::var_os("CARGO_HOME")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            #[allow(deprecated)]
            std::env::home_dir().unwrap().join(".cargo")
        })
}

/// A Cargo home with the linker that this computer needs and one more setting.
fn cargo_home(extra: &str) -> Option<tempfile::TempDir> {
    let base = fs::read_to_string(user_cargo_home().join("config.toml")).unwrap_or_default();
    // A second table with the same name would be invalid TOML.
    let table = extra.lines().find(|line| line.starts_with('['));
    if table.is_some_and(|table| base.contains(table)) {
        return None;
    }
    let home = tempfile::tempdir().unwrap();
    // A top-level key has to come before every table.
    let text = match table {
        Some(_) => format!("{base}\n{extra}\n"),
        None => format!("{extra}\n{base}\n"),
    };
    fs::write(home.path().join("config.toml"), text).unwrap();
    Some(home)
}

/// Wrapping arithmetic would turn a panic into a wrong pass.
#[test]
fn cargo_settings_cannot_turn_overflow_checks_off() {
    let finds_overflow = |command: &mut Command, setting: &str| {
        let value = json(command, ADD);
        assert_eq!(value["exit_code"], 7, "{setting}: {value}");
        let failure = &target(&value, "add")["failure"];
        assert_eq!(failure["kind"], "function_panicked", "{setting}: {value}");
    };
    for setting in [
        "[profile.dev]\noverflow-checks = false",
        "[profile.dev.package.verificable-subject]\noverflow-checks = false",
        "[build]\nrustflags = ['-Coverflow-checks=off']",
        "[target.'cfg(all())']\nrustflags = ['-Coverflow-checks=off']",
        "[target.'cfg(all())']\nrunner = 'false'",
        "[build]\ntarget = 'wasm32-unknown-unknown'",
        "[env]\nRUSTFLAGS = { value = '-Coverflow-checks=off', force = true }",
        "[profile.dev]\ndebug-assertions = false",
    ] {
        if let Some(home) = cargo_home(setting) {
            finds_overflow(command(&[]).env("CARGO_HOME", home.path()), setting);
        }
    }
    let off = "-Coverflow-checks=off";
    for (name, value) in [
        ("RUSTFLAGS", off),
        ("CARGO_ENCODED_RUSTFLAGS", off),
        ("CARGO_BUILD_RUSTFLAGS", off),
        ("CARGO_PROFILE_DEV_OVERFLOW_CHECKS", "false"),
        ("CARGO_PROFILE_DEV_DEBUG_ASSERTIONS", "false"),
        ("CARGO_PROFILE_DEV_INHERITS", "release"),
    ] {
        finds_overflow(command(&[]).env(name, value), name);
    }
}

/// The program looks for the checks itself, because without them no result
/// counts. No known Cargo setting can still do this, so replace Cargo.
#[cfg(unix)]
#[test]
fn a_program_without_debug_assertions_has_no_result() {
    use std::os::unix::fs::PermissionsExt;
    let path = std::env::var_os("PATH").unwrap();
    let real = std::env::split_paths(&path).map(|dir| dir.join("cargo"));
    let real = real.into_iter().find(|file| file.is_file()).unwrap();
    let bin = tempfile::tempdir().unwrap();
    let cargo = bin.path().join("cargo");
    let script =
        format!("#!/bin/sh\nCARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false exec {real:?} \"$@\"\n");
    fs::write(&cargo, script).unwrap();
    fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755)).unwrap();
    let dirs = std::iter::once(bin.path().to_owned()).chain(std::env::split_paths(&path));
    let output = run(
        command(&[]).env("PATH", std::env::join_paths(dirs).unwrap()),
        ADD,
    );
    assert_eq!(output.status.code(), Some(3), "{output:?}");
    let message = String::from_utf8(output.stderr).unwrap();
    assert!(message.contains("debug assertions"), "{message}");
}

#[test]
fn settings_above_the_temporary_directory_are_refused() {
    // In a shared /tmp, the command would choose another directory.
    let root = verificable::Workspace::create(None).unwrap();
    let project = root.dir().join("project");
    let temporary = project.join("tmp");
    fs::create_dir_all(&temporary).unwrap();
    fs::create_dir(project.join(".cargo")).unwrap();
    for (file, text) in [
        (
            ".cargo/config.toml",
            "[profile.dev]\noverflow-checks = false",
        ),
        ("rust-toolchain.toml", "[toolchain]\nchannel = 'nightly'"),
    ] {
        let path = project.join(file);
        fs::write(&path, text).unwrap();
        let mut command = command(&["--cases", "10"]);
        for name in ["TMPDIR", "TMP", "TEMP"] {
            command.env(name, &temporary);
        }
        let output = run(&mut command, ADD);
        assert_eq!(output.status.code(), Some(3), "{file}: {output:?}");
        let message = String::from_utf8(output.stderr).unwrap();
        assert!(message.contains("Choose a clean TMPDIR"), "{message}");
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(text.starts_with("incomplete add "), "{text}");
        // Nothing was built, and the private directory is gone.
        assert_eq!(temporary.read_dir().unwrap().count(), 0);
        fs::remove_file(path).unwrap();
    }
}

/// The program for loops has no dependencies, so an override has no target.
#[test]
fn a_paths_override_cannot_replace_the_tested_code() {
    let copy = tempfile::tempdir().unwrap();
    fs::create_dir(copy.path().join("src")).unwrap();
    fs::write(copy.path().join("src/main.rs"), "fn main() {}").unwrap();
    fs::write(
        copy.path().join("Cargo.toml"),
        "[package]\nname = 'verificable-subject'\nversion = '0.0.0'\nedition = '2024'\n[workspace]\n",
    )
    .unwrap();
    let home = cargo_home(&format!("paths = ['{}']", copy.path().display())).unwrap();
    let value = json(command(&[]).env("CARGO_HOME", home.path()), ADD);
    let failed = target(&value, "add")["failure"]["kind"] == "function_panicked";
    assert!(failed || value["exit_code"] == 3, "{value}");
}

#[test]
fn the_program_sees_a_private_directory_and_no_variables() {
    let source = r#"
pub fn environment(_a: bool) {
    for (name, _) in std::env::vars() {
        let name = name.to_ascii_uppercase();
        let known = ["HOME", "USERPROFILE", "TMPDIR", "TMP", "TEMP", "SYSTEMROOT"];
        // macOS adds this one to every process.
        assert!(known.contains(&name.as_str()) || name.starts_with("__CF"), "{name}");
    }
    let here = std::env::current_dir().unwrap().canonicalize().unwrap();
    assert_eq!(std::env::temp_dir().canonicalize().unwrap(), here);
    assert_eq!(here.file_name().unwrap(), "run");
}
"#;
    let dir = verificable::Workspace::create(None).unwrap();
    let keep = dir.dir().join("kept");
    let value = json(
        command(&["--keep", keep.to_str().unwrap()]).env("SECRET_TOKEN", "x"),
        source,
    );
    assert_eq!(value["exit_code"], 6, "{value}");
    assert!(
        fs::read_to_string(keep.join("direct/src/subject.rs"))
            .unwrap()
            .contains("pub fn environment")
    );
}

#[test]
fn provable_functions_are_never_downgraded_to_tested() {
    let source = format!(
        "{}\n{GOOD}",
        "#[hax_lib::ensures(|r| r <= 9)]\npub fn cap(x: u8) -> u8 { if x > 9 { 9 } else { x } }"
    );
    let value = json(&mut command(&["--cases", "20"]), &source);
    assert_eq!(
        (&value["status"], &value["exit_code"]),
        (&"incomplete".into(), &8.into()),
        "{value}"
    );
    let cap = target(&value, "cap");
    assert_eq!(
        (&cap["status"], &cap["methods"]),
        (&"proof_required".into(), &serde_json::json!([]))
    );
    assert!(cap["reason"].as_str().unwrap().contains("--prove"));
    assert_eq!(cap["outside_proof"], Value::Null);
    assert_eq!(target(&value, "insert")["status"], "tested");
    assert!(target(&value, "insert")["outside_proof"].is_string());

    // Without tools, the proof run reports the missing tool, not a test.
    let only = planned("pub fn half(x: u32) -> u32 { x / 2 }");
    assert_eq!(target(&only, "half")["status"], "proof_required");
    let home = tempfile::tempdir().unwrap();
    let proof = json(
        command(&["--prove"])
            .env("PATH", "")
            .env("CARGO_HOME", home.path()),
        "pub fn half(x: u32) -> u32 { x / 2 }",
    );
    assert_eq!(
        (&proof["exit_code"], &target(&proof, "half")["status"]),
        (&3.into(), &"proof_required".into())
    );
}

#[test]
fn a_failing_test_stops_the_proof_run() {
    let source = "pub fn half(x: u32) -> u32 { x / 2 }\npub fn bad(d: &[u8]) { for b in d { assert!(*b < 9) } }";
    let value = json(&mut command(&["--prove"]), source);
    assert_eq!(value["exit_code"], 7);
    let half = target(&value, "half");
    assert_eq!(half["status"], "proof_required");
    assert!(
        half["reason"].as_str().unwrap().contains("did not start"),
        "{half}"
    );
}

#[test]
fn everything_that_cannot_be_tested_is_listed_with_a_reason() {
    let cases = [
        (
            "pub fn f<T>(x: T) -> T { loop { break x } }",
            "f",
            "generic",
        ),
        (
            "pub fn f(x: &dyn Fn(u8)) { for i in 0..3 { x(i) } }",
            "f",
            "no input generator",
        ),
        (
            "pub fn f(x: *const u8) { for _ in 0..3 {} }",
            "f",
            "no input generator",
        ),
        (
            "pub struct A(Vec<A>); pub fn f(x: A) { for _ in 0..3 {} }",
            "f",
            "recursive",
        ),
        (
            "pub fn f(x: Missing) { for _ in 0..3 {} }",
            "f",
            "no input generator",
        ),
        (
            "pub fn f(x: u8) { for _ in 0..3 { crate::g() } }",
            "f",
            "enclosing crate",
        ),
        (
            "pub fn f(x: u8) { for _ in 0..3 { rand::random() } }",
            "f",
            "`rand`",
        ),
        (
            "use rand::random; pub fn f(x: u8) { for _ in 0..3 { random() } }",
            "f",
            "`rand`",
        ),
        (
            "#[cfg(unix)] pub fn f(x: u8) { for _ in 0..3 {} }",
            "f",
            "`cfg`",
        ),
        (
            "pub fn f(x: u8) { #[cfg(unix)] for _ in 0..3 {} }",
            "f",
            "cfg",
        ),
        (
            "extern \"C\" { fn g(); } pub fn f(x: u8) { for _ in 0..3 { unsafe { g() } } }",
            "f",
            "another language",
        ),
        (
            "pub fn f(x: u8) { std::thread::spawn(|| {}); }",
            "f",
            "order",
        ),
        (
            "use std::thread; pub fn f(x: u8) { thread::scope(|_| {}); }",
            "f",
            "order",
        ),
        (
            "macro_rules! m { ($a:ident) => { std::$a::spawn(|| {}) } } pub fn f(x: u8) { m!(thread); }",
            "f",
            "order",
        ),
        (
            "pub fn f(x: u8) -> impl Iterator<Item = u8> { 0..x }",
            "f",
            "impl Trait",
        ),
        (
            "pub fn f(x: &mut Vec<u8>) -> &u8 { for _ in 0..3 {} &x[0] }",
            "f",
            "borrow",
        ),
        (
            "#[hax_lib::requires(forall(|i: u8| i < 3))] pub fn f(x: u8) { for _ in 0..3 {} }",
            "f",
            "forall",
        ),
        (
            "#[hax_lib::ensures(|r| future(x) == 3)] pub fn f(x: u8) { for _ in 0..3 {} }",
            "f",
            "future",
        ),
        (
            "#[hax_lib::decreases(x)] pub fn f(x: u8) { for _ in 0..3 {} }",
            "f",
            "attribute",
        ),
        (
            "#[cfg_attr(test, inline)] pub fn f(x: u8) { for _ in 0..3 {} }",
            "f",
            "attribute",
        ),
        (
            "#[cfg_attr(any(), verificable::cancel_invariant(true))] pub fn f(x: u8) { for _ in 0..3 {} }",
            "f",
            "async",
        ),
        ("mod inner { pub fn f() {} }", "mod inner", "module"),
        (
            "trait T { fn f(&self) { loop {} } }",
            "trait T",
            "concrete type",
        ),
        ("make! { f }", "make!", "macro"),
        (
            "struct A; impl Drop for A { fn drop(&mut self) { loop {} } }",
            "A::drop",
            "trait implementation",
        ),
        (
            "struct A<T>(T); impl<T> A<T> { fn f(&self) { loop {} } }",
            "A<T>::f",
            "plain type",
        ),
    ];
    for (source, name, reason) in cases {
        let value = planned(source);
        // Only the module case can contain a provable neighbor.
        assert!(
            matches!(value["exit_code"].as_u64(), Some(2 | 8)),
            "{source}: {value}"
        );
        let target = target(&value, name);
        assert_eq!(target["status"], "unsupported", "{source}: {target}");
        let text = target["reason"].as_str().unwrap();
        assert!(text.contains(reason), "{source}: {text}");
    }
}

#[test]
fn invalid_requests_are_input_errors() {
    for args in [
        &["--cases", "0"][..],
        &["--cases", "x"],
        &["--seed", "-1"],
        &["--seed", "1", "--seed", "2"],
        &["--replay", "v1-00"],
        &["--function", "sum", "--replay", "v1-0"],
        &["--function", "sum", "--replay", "nonsense"],
        &["--function", "missing"],
        &["--unknown"],
    ] {
        let value = json(command(args).env("PATH", ""), BAD);
        assert_eq!(
            (&value["status"], &value["exit_code"]),
            (&"input_error".into(), &2.into()),
            "{args:?}: {value}"
        );
        assert!(value["error"]["message"].is_string());
    }
    for source in ["fn", "", "struct A;"] {
        assert_eq!(planned(source)["exit_code"], 2, "{source}");
    }
}

/// The proof commands must not drop an invariant that they cannot check.
#[test]
fn proofs_refuse_a_cancellation_invariant() {
    let attribute = "#[cfg_attr(any(), verificable::cancel_invariant(x > 0))]\n";
    for source in [
        format!("{attribute}pub fn f(x: u8) -> u8 {{ x }}"),
        format!("{attribute}pub async fn f(x: u8) -> u8 {{ x }}\npub fn g(x: u8) -> u8 {{ x }}"),
    ] {
        let scan = verificable::scan(&source, None).unwrap();
        assert!(scan.excluded[0].explicit_contract);
        assert!(
            scan.blockers
                .iter()
                .any(|b| b.contains("unsupported explicit contract at line 1")),
            "{scan:?}"
        );
        assert!(matches!(
            verificable::plan(&source, None),
            Err(verificable::Error::Input(_))
        ));
    }
}

const PINNED: &str =
    "#[hax_lib::ensures(|r| r <= data.len())]\npub fn zeros(data: &[u8]) -> usize {";

fn registered(
    source: &str,
    pins: &[Pin<'_>],
) -> Result<verificable::testing::TestReport, verificable::Error> {
    let tester = Tester {
        cases: 50,
        ..Tester::default()
    };
    tester.check_registered(source, None, pins)
}

#[test]
fn a_registered_test_notices_every_change_of_scope() {
    let body = "let mut n = 0; for b in data { if *b == 0 { n += 1 } } n }";
    let source = format!("{PINNED} {body}");
    let pin = Pin {
        name: "zeros",
        methods: &[Method::Pbt],
        header: PINNED,
        uses: &[],
    };
    let report = registered(&source, &[pin]).unwrap();
    assert_eq!(
        (report.exit_code(), report.targets[0].status),
        (6, Status::Tested)
    );
    assert_eq!(report.targets[0].methods[0].status, MethodStatus::Passed);

    let rejects = |source: &str, pins: &[Pin<'_>]| {
        let error = registered(source, pins).unwrap_err().to_string();
        assert!(error.contains("changed after registration"), "{error}");
    };
    // A weaker contract, a new function, a removed one and other methods.
    rejects(&source.replace("r <= data", "r <= 1 + data"), &[pin]);
    rejects(
        &format!("{source}\npub fn half(x: u8) -> u8 {{ x / 2 }}"),
        &[pin],
    );
    rejects(
        &source,
        &[
            pin,
            Pin {
                name: "gone",
                ..pin
            },
        ],
    );
    rejects(&source, &[]);
    rejects(
        &source,
        &[Pin {
            methods: &[],
            ..pin
        }],
    );
    rejects(
        &source,
        &[Pin {
            methods: &[Method::Pbt, Method::Miri],
            ..pin
        }],
    );
    rejects(&source, &[Pin { header: "", ..pin }]);
}

/// A contract means what the code that it calls says.
#[test]
fn a_registered_test_notices_a_change_below_the_contract() {
    let source = r"
use std::cmp::Ordering as Order;
/// The largest value that counts.
const LIMIT: u8 = 9;
macro_rules! low { ($b:expr) => { *$b <= LIMIT } }
fn small(b: &u8) -> bool { low!(b) && b.cmp(&0) != Order::Less }
fn unrelated() -> u8 { 1 }
pub struct Data { bytes: Vec<u8> }
impl Data {
    const START: usize = 0;
    fn all(&self) -> usize { self.bytes[Self::START..].iter().filter(|b| small(b)).count() }
    pub fn other(&self) -> u8 { unrelated() }
    #[hax_lib::ensures(|n| n == self.all())]
    pub fn count(&self) -> usize {
        let mut n = 0;
        for b in &self.bytes { if *b < 10 { n += 1 } }
        n
    }
}
";
    let count = |source: &str| {
        let tester = Tester {
            cases: 50,
            ..Tester::default()
        };
        let name = Some("Data::count");
        let plan = tester.plan(source, name).unwrap();
        let uses = plan.targets[0].uses.clone();
        move |changed: &str| {
            let uses: Vec<_> = uses.iter().map(String::as_str).collect();
            let pin = Pin {
                name: "Data::count",
                methods: &[Method::Pbt],
                header: "#[hax_lib::ensures(|n| n == self.all())]\n    pub fn count(&self) -> usize {",
                uses: &uses,
            };
            tester.check_registered(changed, name, &[pin])
        }
    };
    let check = count(source);
    assert_eq!(check(source).unwrap().exit_code(), 6);
    for (from, to, shown) in [
        ("LIMIT: u8 = 9", "LIMIT: u8 = 255", "const LIMIT: u8 = "),
        (
            "low!(b) &&",
            "b.cmp(b) == Order::Equal ||",
            "fn small(b: &u8) -> bool",
        ),
        ("*$b <= LIMIT", "*$b <= *$b", "macro_rules! low"),
        (
            "Ordering as Order",
            "Ordering as Order2",
            "use std::cmp::Ordering as Order",
        ),
        ("|b| small(b)", "|_| true", "fn all(&self) -> usize"),
        (
            "START: usize = 0",
            "START: usize = 1",
            "const START: usize = ",
        ),
        (
            "bytes: Vec<u8> }",
            "bytes: Vec<u8>, rest: u8 }",
            "pub struct Data {",
        ),
    ] {
        assert!(source.contains(from), "{from}");
        let error = check(&source.replace(from, to)).unwrap_err().to_string();
        assert!(
            error.contains("the contract of Data::count, which uses `")
                && error.contains(shown)
                && error.contains("changed after registration"),
            "{from}: {error}"
        );
    }
    // The body and code that the contract does not reach can change, and
    // items can move.
    for (from, to) in [
        ("*b < 10", "*b <= 9"),
        ("-> u8 { 1 }", "-> u8 { 2 }"),
        ("unrelated() }", "3 }"),
        ("fn unrelated", "\n\nfn unrelated"),
    ] {
        let report = check(&source.replace(from, to)).unwrap();
        assert_eq!(report.exit_code(), 6, "{from}");
    }
}

fn init(root: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_cargo-verificable"))
        .args(["verificable", "init", "--test"])
        .args(args)
        .current_dir(root)
        .output()
        .unwrap()
}

#[test]
fn init_registers_tested_and_proved_functions_together() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let manifest = format!(
        "[package]\nname='consumer'\nversion='0.1.0'\nedition='2024'\n[dev-dependencies]\nverificable='={}'\n",
        env!("CARGO_PKG_VERSION")
    );
    fs::write(root.join("Cargo.toml"), manifest).unwrap();
    fs::create_dir(root.join("src")).unwrap();
    let source = format!(
        "{PINNED}\n    data.iter().filter(|b| **b == 0).count()\n}}\n\npub fn half(x: u8) -> u8 {{\n    x / 2\n}}\n"
    );
    fs::write(root.join("src/lib.rs"), &source).unwrap();
    let result = init(root, &[]);
    assert!(result.status.success(), "{result:?}");
    let said = String::from_utf8(result.stdout).unwrap();
    assert!(
        said.contains("zeros is tested with pbt") && said.contains("half must be proved by Lean"),
        "{said}"
    );
    let test = fs::read_to_string(root.join("tests/verificable_tested.rs")).unwrap();
    assert!(
        test.contains(&format!(
            "Pin {{ name: \"zeros\", methods: &[Method::Pbt], header: {PINNED:?}, uses: &[] }}"
        )),
        "{test}"
    );
    assert!(
        test.contains(
            "Pin { name: \"half\", methods: &[], header: \"pub fn half(x: u8) -> u8 {\", uses: &[] }"
        ),
        "{test}"
    );
    // The pins in the file are exactly what the library accepts.
    let pins = [
        Pin {
            name: "zeros",
            methods: &[Method::Pbt],
            header: PINNED,
            uses: &[],
        },
        Pin {
            name: "half",
            methods: &[],
            header: "pub fn half(x: u8) -> u8 {",
            uses: &[],
        },
    ];
    let empty = Tester {
        cases: 0,
        ..Tester::default()
    };
    let error = empty
        .check_registered(&source, None, &pins)
        .unwrap_err()
        .to_string();
    assert!(error.contains("at least one input"), "{error}");

    // The same registration again changes nothing. Another one is refused.
    assert!(init(root, &[]).status.success());
    let other = init(root, &["--function", "zeros"]);
    assert_eq!(other.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&other.stderr).contains("refusing to replace"),
        "{other:?}"
    );
    assert_eq!(
        fs::read_to_string(root.join("tests/verificable_tested.rs")).unwrap(),
        test
    );

    fs::remove_dir_all(root.join("tests")).unwrap();
    fs::write(
        root.join("src/lib.rs"),
        format!("{source}pub fn any<T>(x: T) -> T {{ x }}\n"),
    )
    .unwrap();
    let refused = init(root, &[]);
    assert_eq!(refused.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("any cannot be tested or proved"),
        "{refused:?}"
    );
    assert!(!root.join("tests").exists());
}
