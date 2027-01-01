//! Run with cargo test --locked --test balance -- --ignored.
//! Each CLI invocation gets its own extraction, even with a warm proof cache.
use super::{ORIGINAL, POST, Workspace, controls};
use serde_json::Value;
use std::{fs, path::Path, process::Command};

const VARIANTS: &str = r#"
#[hax_lib::ensures(|r| r == state)]
pub fn reversed(state: u64) -> u64 {
    let mut cursor: u64 = 0;
    let mut left: u64 = state;
    while cursor < state { left -= 1; cursor += 1; }
    cursor
}

#[hax_lib::requires(n > 0)]
#[hax_lib::ensures(|r| r == 1)]
pub fn leave_one(n: u8) -> u8 {
    let mut i = 0u8;
    let mut remaining = n;
    while i + 1 < n { i += 1; remaining -= 1; }
    remaining
}
"#;

fn check(dir: &Path, name: &str, source: &str, code: i32) -> Value {
    let file = format!("{name}.rs");
    fs::write(dir.join(&file), source).unwrap();
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cargo-verificable"));
    cmd.current_dir(dir)
        .args(["verificable", "--fresh", "--json", "--keep", name]);
    if code == 0 {
        cmd.arg("--inspect");
    }
    let out = cmd.arg(&file).output().unwrap();
    assert_eq!(out.status.code(), Some(code), "{name}: {out:?}");
    let row: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(row["exit_code"], code);
    assert_eq!(row["verified"], code == 0);
    assert_eq!(row["file_verified"], code == 0);
    if code == 2 {
        assert_eq!(row["status"], "input_error");
        assert!(!dir.join(name).exists());
        return row;
    }
    assert_eq!(row["incremental"]["reused_theorems"], 0);
    assert_eq!(row["incremental"]["replayed_now"], row["replayed"]);
    let root = dir.join(name);
    let projected = fs::read_to_string(root.join("src/lib.rs")).unwrap();
    if source == ORIGINAL {
        assert_eq!(
            projected,
            format!("#[hax_lib::ensures(|verificable_result| true)]\n{source}")
        );
    } else {
        assert_eq!(projected, source);
    }
    for (log, module) in [
        ("correspondence-replay", "Correspondence"),
        ("spec-replay", "Check"),
        ("replay", "VerificableProof"),
    ] {
        let path = root.join(format!("{log}.log"));
        if code == 0 {
            assert_eq!(
                fs::read_to_string(path).unwrap().trim(),
                format!("replaying {module}")
            );
        } else {
            assert!(!path.exists());
        }
    }
    row
}

#[test]
#[ignore = "runs fresh hax extractions, Lean proofs and all three kernel replays"]
fn proves_the_original_and_leaves_each_bad_obligation_open() {
    let scratch = Workspace::create(None).unwrap();
    let dir = scratch.dir();
    let plain = check(dir, "plain", ORIGINAL, 0);
    assert_eq!(plain["replayed"], 1);
    assert_eq!(plain["theorems"][0]["mode"], "panic-freedom");

    let source = format!("{POST}\n{ORIGINAL}");
    let good = check(dir, "good", &format!("{source}{VARIANTS}"), 0);
    assert_eq!(good["replayed"], 3);
    let proof = &good["theorems"][0];
    assert_eq!(proof["name"], "subject.count_on.spec.proof");
    assert_eq!(proof["mode"], "contracts");
    assert_eq!(proof["goals"], 4);
    assert_eq!(
        proof["correspondence"]["body"],
        "Verificable.Source.count_on.body_eq"
    );
    assert_eq!(
        proof["correspondence"]["post"],
        "Verificable.Source.count_on.post_eq"
    );
    assert_eq!(
        good["theorems"][2]["correspondence"]["pre"],
        "Verificable.Source.leave_one.pre_eq"
    );
    let declarations = good["inspection"]["declarations"].as_array().unwrap();
    for name in [
        "subject.count_on_loop",
        "subject.count_on_loop.body",
        "Verificable.Source.count_on.correct",
    ] {
        assert!(declarations.iter().any(|d| d["name"] == name), "{name}");
    }
    let audit = fs::read_to_string(dir.join("good/audit.log")).unwrap();
    for name in ["count_on", "reversed", "leave_one"] {
        assert!(
            audit
                .lines()
                .any(|line| line == format!("VERIFICABLE LOOP subject.{name}"))
        );
    }
    check_audit(dir);

    let bad = check(dir, "bad", &controls(), 1);
    assert_eq!(bad["status"], "open_goals");
    assert_eq!(bad["replayed"], 0);
    assert_eq!(bad["open_goals"]["origin"], "local");
    assert!(!dir.join("bad/audit.log").exists());
    let goals = bad["open_goals"]["obligations"].as_array().unwrap();
    assert_eq!(goals.len(), 7);
    for name in [
        "wrong_result",
        "short",
        "underflow",
        "overflow",
        "stalled",
        "wrong_post",
        "bad_invariant",
    ] {
        assert!(
            goals
                .iter()
                .any(|g| g["declaration"] == format!("subject.{name}.spec.proof")),
            "{bad}"
        );
    }
    check(
        dir,
        "unsupported",
        &source.replace("while i < n", "for _ in 0..n"),
        2,
    );
}

fn check_audit(dir: &Path) {
    let mismatches = r#"import VerificableProof
import Audit
/-- error: wrong balance arguments for subject.count_on -/
#guard_msgs in
run_cmd Verificable.auditBalance `subject.count_on "U16" 1 1 .indexFirst false
/-- error: wrong first balance step for subject.count_on -/
#guard_msgs in
run_cmd Verificable.auditBalance `subject.count_on "U8" 2 1 .indexFirst false
/-- error: wrong second balance step for subject.count_on -/
#guard_msgs in
run_cmd Verificable.auditBalance `subject.count_on "U8" 1 2 .indexFirst false
/-- error: wrong first balance step for subject.count_on -/
#guard_msgs in
run_cmd Verificable.auditBalance `subject.count_on "U8" 1 1 .balanceFirst false
/-- error: wrong balance guard addition for subject.count_on -/
#guard_msgs in
run_cmd Verificable.auditBalance `subject.count_on "U8" 1 1 .inGuard false
/-- error: wrong balance result for subject.count_on -/
#guard_msgs in
run_cmd Verificable.auditBalance `subject.count_on "U8" 1 1 .indexFirst true
"#;
    let file = dir.join("Mismatches.lean");
    fs::write(&file, mismatches).unwrap();
    let out = Command::new("lake")
        .current_dir(dir.join("good/proofs/lean"))
        .args(["env", "lean", "-DwarningAsError=true"])
        .arg(file)
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
}
