#!/usr/bin/env bash
# Run from this checkout with cargo-verificable 0.1.2 on PATH.
# Pass a fresh directory to retain the two proof workspaces and logs.
set -euo pipefail
demo=$(cd "$(dirname "$0")" && pwd)
if (( $# == 0 )); then
  work=$(mktemp -d)
  trap 'rm -rf "$work"' EXIT
elif (( $# == 1 )); then
  work=$1
  mkdir -- "$work"
else
  echo "usage: bash demo/quota/reproduce.sh [NEW_DIR]" >&2
  exit 2
fi
mkdir "$work/src"
cp "$demo/../../lean/input.toml" "$work/Cargo.toml"
cp "$demo/../../lean/input.lock" "$work/Cargo.lock"
cd -- "$work"

# Change only the guard that releases a reservation. The return value and
# both contracts stay intact. No thread scheduling is involved.
sed 's/^        if accepted {$/        if releasable {/' "$demo/quota.rs" > src/lib.rs
diff -u "$demo/quota.rs" src/lib.rs || test "$?" = 1
cargo test --locked --lib ordinary -- --nocapture | tee ordinary.log
grep -Fq 'Retry cancel A returned false, total = 5' ordinary.log

broken=0
cargo verificable --function Quota::cancel --keep broken src/lib.rs || broken=$?
regression=0
cargo test --locked --lib stale_cancel -- --nocapture 2>&1 | tee regression.log || regression=$?
test "$regression" = 101
grep -Fq 'Expected (2, 3, 2), actual (5, 0, 2)' regression.log

# Restore exactly the source under version control and check both methods.
cp "$demo/quota.rs" src/lib.rs
cargo test --locked --lib -- --nocapture --test-threads=1 | tee fixed-tests.log
grep -Fq 'Expected (2, 3, 2), actual (2, 3, 2)' fixed-tests.log
cargo verificable --keep fixed src/lib.rs | tee fixed.log
cmp "$demo/quota.rs" src/lib.rs
test "$broken" = 1
grep -Fxq 'DIAGNOSTICS OPEN' broken/prove.log
test ! -e broken/replay.log
grep -Eq '^replayed 2 theorem\(s\) vrml=' fixed.log
grep -Fxq 'replaying VerificableProof' fixed/replay.log
