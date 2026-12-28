#!/usr/bin/env bash
# Prove panic freedom with no user annotations, then remove the sole guard.
set -euo pipefail
work="$1"
mkdir "$work"
cp cases/plain.rs "$work/safe.rs"
sed 's/if x < 255 { x + 1 } else { x }/x + 1/' "$work/safe.rs" > "$work/overflow.rs"

cargo verificable --verbose --keep "$work/good" "$work/safe.rs" | tee "$work/result"
grep -Eq '^verified subject.bump.spec.proof goals=[1-9][0-9]* .* mode=panic-freedom$' "$work/result"
grep -q '^replayed 1 theorem(s) vrml=' "$work/result"
cat "$work/good"/{prove,audit,replay}.log
grep -q '^\[vrml.ladder\] discharged by ' "$work/good/prove.log"
grep -Fxq 'replaying VerificableProof' "$work/good/replay.log"
cmp cases/plain.rs "$work/safe.rs"

status=0
# The caller's release or development settings must never turn x + 1
# into a wrapping operation in the extracted program.
CARGO_PROFILE_DEV_OVERFLOW_CHECKS=false CARGO_PROFILE_RELEASE_OVERFLOW_CHECKS=false \
CARGO_PROFILE_DEV_DEBUG_ASSERTIONS=false CARGO_BUILD_RUSTFLAGS=-Coverflow-checks=no \
RUSTFLAGS=-Coverflow-checks=no CARGO_ENCODED_RUSTFLAGS=-Coverflow-checks=no \
cargo verificable --verbose --keep "$work/bad" "$work/overflow.rs" || status=$?
test "$status" -eq 1
grep -Fxq 'DIAGNOSTICS OPEN' "$work/bad/prove.log"
test ! -e "$work/bad/replay.log"
for pair in 'good safe' 'bad overflow'; do
  read -r dir src <<< "$pair"
  copy="$work/$dir/src/lib.rs"
  grep -Fxq '#[hax_lib::ensures(|verificable_result| true)]' "$copy"
  tail -n +2 "$copy" | cmp - "$work/$src.rs"
  cat "$work/$dir/proofs/lean/Subject/Extraction"/{Funs,Specs}.lean
done

# The native counterexample uses only the original unannotated Rust.
cat > "$work/witness.rs" <<'RUST'
mod safe;
mod overflow;
fn main() {
    for x in 0..255 {
        assert_eq!(safe::bump(x), overflow::bump(x));
    }
    assert_eq!(safe::bump(255), 255);
    println!("guarded bump(255) = 255, calling the unguarded version");
    println!("unexpected return: {}", overflow::bump(255));
}
RUST
rustc +1.100.1 --edition=2024 -C overflow-checks=yes "$work/witness.rs" -o "$work/witness"
ulimit -c 0
if "$work/witness" > "$work/witness.log" 2>&1; then exit 1; fi
cat "$work/witness.log"
grep -Fxq 'guarded bump(255) = 255, calling the unguarded version' "$work/witness.log"
grep -Fq 'overflow.rs:' "$work/witness.log"
grep -Fq 'attempt to add with overflow' "$work/witness.log"
cd "$work/bad/proofs/lean"
cat > Overflow.lean <<'LEAN'
import Subject.Extraction
import Hax
open Aeneas.Std

theorem overflow_at_255 : subject.bump 255#u8 = RustM.fail .panic := rfl
#print axioms overflow_at_255
run_cmd do
  let deps ← Lean.collectAxioms `overflow_at_255
  unless deps.all (fun ax => #[`propext, `Classical.choice, `Quot.sound].contains ax) do
    throwError "unexpected assumption in {deps}"
LEAN
timeout 120 lake env lean -DwarningAsError=true Overflow.lean
