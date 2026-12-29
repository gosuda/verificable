#!/usr/bin/env bash
# Test and prove functions with the real Lean tools, in a file and a project.
# The Rust suite covers every result that needs no proof.
set -euo pipefail
if [[ ${REGISTRY:-false} == true ]]; then
  # shellcheck source=ci/official_cargo.sh
  source "$GITHUB_WORKSPACE/ci/official_cargo.sh"
fi
work="$1"
mkdir "$work"
cd "$work"
cat > mixed.rs <<'RUST'
#[hax_lib::ensures(|r| r <= 9)]
pub fn cap(x: u8) -> u8 { if x > 9 { 9 } else { x } }

#[hax_lib::ensures(|r| r <= data.len() && data[..r].iter().all(|b| *b == 32))]
pub fn spaces(data: &[u8]) -> usize {
    let mut i = 0;
    while i < data.len() && data[i] == 32 { i += 1; }
    i
}
RUST

# expect CODE NAME ARGUMENTS... runs the command and keeps its output.
expect() {
  local code=$1 name=$2 status=0
  shift 2
  cargo verificable test "$@" > "$name.txt" 2> "$name.err" || status=$?
  cat "$name.txt" "$name.err"
  test "$status" -eq "$code"
}

expect 8 unproved mixed.rs
grep -q '^proof_required cap ' unproved.txt
grep -q '^tested spaces ' unproved.txt

expect 6 mixed --prove --keep mixed mixed.rs
grep -q '^verified cap ' mixed.txt
grep -q '^tested spaces ' mixed.txt
grep -Fq 'scope=file: 1 proved, 1 tested.' mixed.txt
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs mixed/proof cap
if grep -Fq spaces mixed/proof/src/lib.rs; then
  echo 'The proof run contains the tested function' >&2
  exit 1
fi

# Without tested functions, --prove can end with 0.
head -n 2 mixed.rs > proved.rs
expect 0 proved --prove --json proved.rs
# A contract that Lean cannot prove stays open. The test does not replace it.
sed 's/{ 9 } else/{ 10 } else/' mixed.rs > open.rs
expect 1 open --prove --json open.rs
# A failing input ends the run before any proof starts.
sed 's/i += 1; }/i += 2; }/' mixed.rs > failing.rs
expect 7 failing --prove --json failing.rs
python3 - <<'PYTHON'
import json
expected = {
    "proved": (True, {"cap": "verified"}),
    "open": (False, {"cap": "open_goals", "spaces": "tested"}),
    "failing": (False, {"cap": "proof_required", "spaces": "failed"}),
}
for name, (verified, targets) in expected.items():
    with open(f"{name}.txt") as file:
        result = json.load(file)
    assert result["verified"] is verified and result["file_verified"] is verified, result
    assert {t["name"]: t["status"] for t in result["targets"]} == targets, result
PYTHON

# With no path, the module declaration is not another proof obligation.
# The same source must keep its result in a file reached through mod.
cargo new --quiet --vcs none --edition 2021 --lib project
(
  cd project
  echo 'mod part;' > src/lib.rs
  for result in proved mixed open failing; do
    cp "../$result.rs" src/part.rs
    case $result in
      proved) code=0 ;;
      mixed) code=6 ;;
      open) code=1 ;;
      failing) code=7 ;;
    esac
    expect "$code" "$result" --prove --json
  done
  python3 - <<'PYTHON'
import json
for name, code in [("proved", 0), ("mixed", 6), ("open", 1), ("failing", 7)]:
    with open(f"{name}.txt") as file:
        result = json.load(file)
    assert result["scope"] == "project" and result["exit_code"] == code, result
    assert result["verified"] is (code == 0), result
    root, part = result["files"]
    assert root["path"] == "src/lib.rs" and root["status"] == "empty", root
    assert part["path"] == "src/part.rs" and part["edition"] == "2021", part
    assert part["exit_code"] == code, part
    statuses = {t["name"]: t["status"] for t in part["targets"]}
    if name == "mixed":
        assert statuses == {"cap": "verified", "spaces": "tested"}, part
    else:
        with open(f"../{name}.txt") as file:
            original = json.load(file)
        assert statuses == {t["name"]: t["status"] for t in original["targets"]}, part
PYTHON
)

# A registered test proves and tests, and notices a change on either side.
cargo new --quiet --vcs none --edition 2021 --lib consumer
cp mixed.rs consumer/src/lib.rs
cd consumer
cargo add --quiet hax-lib@=0.5.1
if [[ ${REGISTRY:-false} == true ]]; then
  cargo add --quiet --dev 'verificable@=0.3.1'
else
  cargo add --quiet --dev --path "$GITHUB_WORKSPACE"
fi
cargo verificable init --test
cat tests/verificable_tested.rs
cargo test --test verificable_tested -- --nocapture 2>&1 | tee ../registered.txt
grep -q '^verified cap ' ../registered.txt
grep -q '^tested spaces ' ../registered.txt
grep -q '^seed=0 edition=2021 ' ../registered.txt
grep -Fq 'test result: ok. 1 passed' ../registered.txt

# Read the public Rust field after real proofs, including a one-target selection
# that proves every selected function but does not cover the original file.
cat > tests/report.rs <<'RUST'
use verificable::testing::Tester;

#[test]
fn only_a_replayed_whole_file_is_verified() {
    let tester = Tester { prove: true, ..Tester::default() };
    let check = |source: &str, function: Option<&str>, code: u8, whole_file: bool| {
        let report = tester.test(source, function).unwrap();
        assert_eq!(report.exit_code(), code, "{report:?}");
        assert_eq!(report.file_verified, whole_file, "{report:?}");
        let json = report.json();
        assert_eq!(json["verified"], code == 0);
        assert_eq!(json["file_verified"], report.file_verified);
    };
    let proved = include_str!("../../proved.rs");
    check(proved, None, 0, true);
    check(proved, Some("cap"), 0, false);
    check(&format!("const UNUSED: u8 = 0;\n{proved}"), None, 0, false);
    check(&proved.replace("{ 9 }", "{ 10 }"), None, 1, false);
    check(include_str!("../../mixed.rs"), None, 6, false);
}
RUST
cargo test --test report

rejected() {
  local name=$1 edit=$2 reason=$3 status=0
  sed "$edit" ../mixed.rs > src/lib.rs
  if cmp -s ../mixed.rs src/lib.rs; then exit 1; fi
  cargo test --test verificable_tested > "../$name.txt" 2>&1 || status=$?
  cat "../$name.txt"
  test "$status" -eq 101
  grep -Fq "$reason" "../$name.txt"
}
rejected contract 's/r <= 9)/r <= 10)/' 'the contract or signature of cap changed after registration'
rejected function 's/{ 9 } else/{ 10 } else/' 'open_goals cap '
