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

# Discount the larger order only when the order sizes differ by at least five
# and the rates by at least two. Each invoice fits in u16 (2 * 181² = 65522).
demo=$(mktemp -d "${TMPDIR:-/tmp}/verificable-tactics.XXXXXXXX")
trap 'rm -rf "$demo"' EXIT
cd "$demo"
cat > bulk.rs <<'RS'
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
cargo verificable --keep bulk bulk.rs | tee bulk.out
grep -Eq '^verified subject\.bulk_savings\.spec\.proof goals=41 .* closed_by=vrml mode=contracts$' bulk.out
grep -Fxq 'replaying VerificableProof' bulk/replay.log
cd bulk/proofs/lean
python3 "$here/compare_tactics.py" bulk_savings
