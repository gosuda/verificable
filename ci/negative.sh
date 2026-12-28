#!/usr/bin/env bash
# Change one implementation literal. Leave both Rust contracts byte-identical.
set -euo pipefail
good="$1"
bad="$2"
sed 's/length < 4097/length < 4096/' "$good/src/lib.rs" > "$bad.rs"
status=0
cargo verificable --verbose --keep "$bad" "$bad.rs" || status=$?
test "$status" -eq 1
test ! -e "$bad/replay.log"
grep -q 'vrml: no ladder rung closed the goal' "$bad/prove.log"
grep -q '⊢ .*length < 4096#u32.*length ≤ 4096#u32' "$bad/prove.log"
grep -q '^VERIFICABLE CHECKED subject.increment.spec.proof ' "$bad/prove.log"
if grep -q '^VERIFICABLE CHECKED subject.valid_length.spec.proof ' "$bad/prove.log"; then
  echo 'the mutated contract was accepted' >&2
  exit 1
fi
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
  VARIANT="$variant" cargo test --locked --manifest-path "$dir/Cargo.toml" --test boundary -- --no-capture
done
