#!/usr/bin/env bash
# Run after a successful packaged verification, using the exact same extraction.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "$1/proofs/lean"
# Remove only the discharger. Require the normalized length goal to remain open.
sed 's/^    using "vrml"$/    using "skip"/' VerificableProof.lean > Without.lean
status=0
timeout 120 lake env lean -DwarningAsError=true Without.lean >without.log 2>&1 || status=$?
cat without.log
test "$status" -eq 1
test "$(grep -Ec '^Without\.lean:[0-9]+:[0-9]+: error: unsolved goals$' without.log)" -eq 2
test "$(grep -c 'error:' without.log)" -eq 2
grep -q '⊢ .*length < 4097#u32.*length ≤ 4096#u32' without.log
for log in ../../prove.log without.log; do
  grep -Fxq 'VERIFICABLE GOALS increment 2' "$log"
  grep -Fxq 'VERIFICABLE GOALS valid_length 3' "$log"
done

python3 "$here/compare_tactics.py" increment valid_length

cp "$here/HeuristicTests.lean" .
timeout 120 lake env lean -DwarningAsError=true -o .lake/build/lib/lean/HeuristicTests.olean \
  HeuristicTests.lean | tee heuristics.log
test "$(grep -c '^\[vrml.ladder\] discharged by ' heuristics.log)" -eq 1
grep -Fxq '[vrml.ladder] discharged by grind' heuristics.log
grep -Fxq "'capacityFits' depends on axioms: [propext, Classical.choice, Quot.sound]" heuristics.log
timeout 120 lake env leanchecker -v HeuristicTests | grep -Fx 'replaying HeuristicTests'

# Extract the three nonlinear examples once, then switch only the discharger.
demo=$(mktemp -d "${TMPDIR:-/tmp}/verificable-tactics.XXXXXXXX")
trap 'rm -rf "$demo"' EXIT
cd "$demo"
cat > arithmetic.rs <<'RS'
// Expand a grid by one row and one column.
#[hax_lib::requires(rows < 255 && columns < 255)]
#[hax_lib::ensures(|extra| extra == rows + columns + 1)]
pub fn added_cells(rows: u16, columns: u16) -> u16 {
    (rows + 1) * (columns + 1) - rows * columns
}

// Assign the lower price to the larger order. Both totals fit in u16.
#[hax_lib::requires(small <= large && low <= high && large < 182 && high < 182)]
#[hax_lib::ensures(|saved| small * high + large * low + saved == small * low + large * high)]
pub fn savings(small: u16, large: u16, low: u16, high: u16) -> u16 {
    let costly = small * low + large * high;
    let cheap = small * high + large * low;
    costly - cheap
}

// Apply that discount only above the size and price thresholds.
#[hax_lib::requires(small <= large && low <= high && large < 182 && high < 182)]
#[hax_lib::ensures(|saved| if large - small < 5 || high - low < 2 {
    saved == 0
} else {
    small * high + large * low + saved == small * low + large * high
})]
pub fn bulk_savings(small: u16, large: u16, low: u16, high: u16) -> u16 {
    if large - small < 5 || high - low < 2 {
        0
    } else {
        let original = small * low + large * high;
        let discounted = small * high + large * low;
        original - discounted
    }
}
RS
cargo verificable --version
cargo verificable --keep arithmetic arithmetic.rs | tee arithmetic.out
grep -Eq '^verified subject\.added_cells\.spec\.proof goals=8 .* closed_by=vrml mode=contracts$' arithmetic.out
grep -Eq '^verified subject\.savings\.spec\.proof goals=15 .* closed_by=vrml mode=contracts$' arithmetic.out
grep -Eq '^verified subject\.bulk_savings\.spec\.proof goals=41 .* closed_by=vrml mode=contracts$' arithmetic.out
grep -Fxq 'replaying VerificableProof' arithmetic/replay.log
cd arithmetic/proofs/lean
python3 "$here/compare_tactics.py" added_cells savings bulk_savings
