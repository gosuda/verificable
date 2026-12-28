#!/usr/bin/env bash
# Change one implementation literal. Leave both Rust contracts byte-identical.
set -euo pipefail
good="$1"
bad="$2"
sed 's/length < 4097/length < 4096/' "$good/src/lib.rs" > "$bad.rs"
status=0
cargo verificable --json --verbose --keep "$bad" "$bad.rs" > "$bad.json" || status=$?
test "$status" -eq 1
python3 ci/results.py boundary "$bad.json"
test ! -e "$bad/replay.log"
grep -q 'vrml: no ladder rung closed the goal' "$bad/prove.log"
grep -q '⊢ .*length < 4096#u32.*length ≤ 4096#u32' "$bad/prove.log"
grep -q '^VERIFICABLE GOALS valid_length 3$' "$bad/prove.log"
grep -q '^DIAGNOSTICS OPEN$' "$bad/prove.log"
test ! -e "$bad/audit.log"
for shared in packages build/lib/lean/Vermilion/Obligations.olean; do
  test "$good/proofs/lean/.lake/$shared" -ef "$bad/proofs/lean/.lake/$shared"
done
test ! "$good/proofs/lean/llbc/subject.llbc" -ef "$bad/proofs/lean/llbc/subject.llbc"
a="$good/proofs/lean/Subject/Extraction"
b="$bad/proofs/lean/Subject/Extraction"
cmp "$a/Specs.lean" "$b/Specs.lean"
cmp "$a/ProofObligations.lean" "$b/ProofObligations.lean"
cmp "$good/proofs/lean/VerificableProof.lean" "$bad/proofs/lean/VerificableProof.lean"
sed 's/length < 4097#u32/length < 4096#u32/' "$a/Funs.lean" | cmp - "$b/Funs.lean"
grep -q 'length < 4096#u32' "$b/Funs.lean"
sha256sum "$a"/*.lean "$b"/*.lean

# Compile and run the original Rust independently of the proof search.
for dir in "$good" "$bad"; do
  mkdir "$dir/tests"
  cat > "$dir/tests/boundary.rs" <<'RUST'
#[test]
fn boundary() {
    for x in 0..255 {
        assert_eq!(subject::increment(x), x + 1);
    }
    let mismatches: Vec<u32> = (0..=4097).chain([u32::MAX])
        .filter(|&x| subject::valid_length(x) != (1..=4096).contains(&x))
        .collect();
    let expected: &[u32] = if env!("VARIANT") == "bad" { &[4096] } else { &[] };
    println!("{}: valid_length(4096) = {}, expected true, mismatches = {:?}",
        env!("VARIANT"), subject::valid_length(4096), mismatches);
    assert_eq!(mismatches, expected);
}
RUST
  variant=good
  if [[ $dir == "$bad" ]]; then variant=bad; fi
  # The two crates and other independent witnesses all have the name subject.
  # Give each source its own build directory even under a shared Cargo profile.
  VARIANT="$variant" CARGO_BUILD_BUILD_DIR="$dir/target" cargo test --locked \
    --target-dir "$dir/target" --manifest-path "$dir/Cargo.toml" --test boundary -- --no-capture
done

cp ci/Witness.lean "$bad/proofs/lean"
(
  cd "$bad/proofs/lean"
  timeout 120 lake env lean -DwarningAsError=true Witness.lean
)
