#!/usr/bin/env bash
# Both contracts must survive selection and the call must forward (y, x).
set -euo pipefail
mkdir "$1"
cp cases/calls.rs "$1/original.rs"
cd "$1"
cargo verificable --function forward original.rs | tee selected.txt
for target in choose forward; do
  grep -F "verified subject.$target.spec.proof " selected.txt
done
grep -E '^(replayed|replay evidence for) 2 theorem\(s\) vrml=' selected.txt

cargo verificable --keep good original.rs | tee report.txt
cmp original.rs good/src/lib.rs
grep -Fx 'VERIFICABLE CALL subject.forward subject.choose 1,0' good/audit.log
for target in choose forward; do
  grep -F "VERIFICABLE CHECKED subject.$target.spec.proof " good/audit.log
  grep -F "verified subject.$target.spec.proof " report.txt
done
grep -F 'replayed 2 theorem(s)' report.txt
python3 -B "$GITHUB_WORKSPACE/ci/results.py" logs good choose forward

sed 's/else { a }/else { b }/' original.rs > helper.rs
sed 's/choose(y, x)/choose(x, y)/' original.rs > order.rs
for change in helper order; do
  code=0
  cargo verificable --keep "$change" "$change.rs" || code=$?
  test "$code" = 1
  grep -Fx 'DIAGNOSTICS OPEN' "$change/prove.log"
  python3 -B "$GITHUB_WORKSPACE/ci/results.py" open "$change"
  cmp good/proofs/lean/Subject/Extraction/Specs.lean "$change/proofs/lean/Subject/Extraction/Specs.lean"
done

# Independently exercise the two implementations that violate the policy.
mkdir -p witness/src
cp "$GITHUB_WORKSPACE/lean/input.toml" witness/Cargo.toml
cp "$GITHUB_WORKSPACE/lean/input.lock" witness/Cargo.lock
cp original.rs helper.rs order.rs witness/src/
cat > witness/src/main.rs <<'RUST'
mod original;
mod helper;
mod order;
fn main() {
    assert_eq!(original::forward(1, 2), 2);
    assert_eq!(original::forward(1, 0), 1);
    assert_eq!(helper::forward(1, 2), 1);
    assert_eq!(order::forward(1, 2), 1);
    println!("forward(1, 2) returned 2 originally and 1 after either edit");
}
RUST
cargo +1.100.1 run --locked --manifest-path witness/Cargo.toml
