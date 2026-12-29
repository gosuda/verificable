#!/usr/bin/env bash
# Rust is extracted, never run: one control deliberately makes no progress.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
mkdir "$1"
cd "$1"

cat > good.rs <<'RS'
#[hax_lib::ensures(|r| r == x)] pub fn count(x: u8) -> u8 { let mut i = 0u8; while i < x { i += 1; } i }

#[hax_lib::ensures(|r| r >= seed && r >= bound && (r == seed || r == bound))]
pub fn climb(seed: u16, bound: u16) -> u16 {
    let mut current = seed;
    while current < bound { current += 1; }
    current
}

#[hax_lib::ensures(|r| r <= start && r <= stop && (r == start || r == stop))]
pub fn descend(stop: u32, start: u32) -> u32 {
    let mut cursor = start;
    while cursor > stop { cursor -= 1; }
    cursor
}

#[hax_lib::requires(from <= end)]
#[hax_lib::ensures(|r| r == end)]
pub fn advance(from: u64, end: u64) -> u64 {
    let mut cursor: u64 = from;
    while cursor < end { cursor += 1u64; }
    cursor
}
RS
cargo verificable --keep good good.rs | tee report.txt
cmp good.rs good/src/lib.rs
for name in count climb descend advance; do
  grep -Fx "VERIFICABLE LOOP subject.$name" good/audit.log
  grep -F "VERIFICABLE CHECKED subject.$name.spec.proof " good/audit.log
  grep -F "verified subject.$name.spec.proof " report.txt
done
grep -F 'replayed 4 theorem(s)' report.txt
python3 -B "$here/results.py" logs good count climb descend advance

# Check that the audit rejects an incorrect account of the actual extraction.
cat > Mismatches.lean <<'LEAN'
import VerificableProof
import Audit
/-- error: wrong loop bound for subject.climb -/
#guard_msgs in
run_cmd Verificable.auditLoop `subject.climb "U16" 0 true 1 true 1
/-- error: wrong loop start literal for subject.count -/
#guard_msgs in
run_cmd Verificable.auditLoop `subject.count "U8" 0 false 1 true 1
/-- error: wrong loop guard or return for subject.descend -/
#guard_msgs in
run_cmd Verificable.auditLoop `subject.descend "U32" 0 true 1 true 1
/-- error: wrong loop update for subject.advance -/
#guard_msgs in
run_cmd Verificable.auditLoop `subject.advance "U64" 1 true 0 true 0
LEAN
(cd good/proofs/lean && lake env lean -DwarningAsError=true ../../../Mismatches.lean)

cat > bad.rs <<'RS'
#[hax_lib::ensures(|r| r != x)]
pub fn wrong(x: u8) -> u8 { let mut i = 0u8; while i < x { i += 1; } i }
#[hax_lib::ensures(|r| r == x)]
pub fn skip(x: u8) -> u8 { let mut i = 0u8; while i < x { i += 2; } i }
#[hax_lib::ensures(|r| true)]
pub fn stalled(x: u8) -> u8 { let mut i = 0u8; while i < x { i += 0; } i }
RS
code=0
cargo verificable --keep bad bad.rs || code=$?
test "$code" = 1
cmp bad.rs bad/src/lib.rs
grep -Fx 'DIAGNOSTICS OPEN' bad/prove.log
for name in wrong skip stalled; do
  grep -F "VERIFICABLE GOALS $name " bad/prove.log
done
if grep -F 'VERIFICABLE CLOSED ' bad/prove.log; then exit 1; fi
python3 -B "$here/results.py" open bad
