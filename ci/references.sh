#!/usr/bin/env bash
# One exclusive scalar borrow. Check both components independently in Rust,
# and check the actual extracted functions before comparing negative controls.
set -euo pipefail
mkdir -p "$1/src" "$1/tests"
cp cases/references.rs "$1/original.rs"
cp lean/input.toml "$1/Cargo.toml"
cp lean/input.lock "$1/Cargo.lock"
cd "$1"
export CARGO_TARGET_DIR="$PWD/target" CARGO_BUILD_BUILD_DIR="$PWD/target"
cat > tests/reference.rs <<'RS'
#[test]
fn old_result_and_final_value() {
    let values = [0u16, 1, 32767, 32768, 65535];
    for x in values {
        for next in values {
            let mut slot = x;
            assert_eq!(subject::read(&slot), x);
            let result = subject::replace(&mut slot, next);
            assert_eq!((result, slot), (x, next));
        }
    }
}
RS
cp original.rs src/lib.rs
cargo test --locked --test reference
cargo verificable --keep good src/lib.rs | tee result.txt
cmp original.rs good/src/lib.rs
grep '^replayed 2 theorem(s)' result.txt
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs good read replace
(
    cd good/proofs/lean
    cat > ReferenceChecks.lean <<'LEAN'
import Subject.Extraction.Funs
open Aeneas Aeneas.Std
example (x : Std.U16) : subject.read x = RustM.ok x := by rfl
example (x next : Std.U16) : subject.replace x next = RustM.ok (x, next) := by rfl
LEAN
    lake env lean -DwarningAsError=true ReferenceChecks.lean
)
sed 's/\*x = next;/\*x = old;/' original.rs > state.rs
sed 's/^    old$/    next/' original.rs > result.rs
for trial in state result; do
    cp "$trial.rs" src/lib.rs
    code=0
    cargo test --locked --test reference > "$trial.txt" 2>&1 || code=$?
    test "$code" = 101
    grep -F 'test old_result_and_final_value ... FAILED' "$trial.txt"
    grep -F 'right: (0, 1)' "$trial.txt"
    if [[ "$trial" == state ]]; then
        grep -F 'left: (0, 0)' "$trial.txt"
    else
        grep -F 'left: (1, 1)' "$trial.txt"
    fi
    code=0
    cargo verificable --keep "$trial" src/lib.rs || code=$?
    test "$code" = 1
    cmp src/lib.rs "$trial/src/lib.rs"
    for file in Specs ProofObligations; do
        cmp "good/proofs/lean/Subject/Extraction/$file.lean" "$trial/proofs/lean/Subject/Extraction/$file.lean"
    done
    grep -Fx 'DIAGNOSTICS OPEN' "$trial/prove.log"
    python3 -B "$GITHUB_WORKSPACE/ci/results.py" open "$trial"
done
