#!/usr/bin/env bash
# Run after a successful packaged verification, using the exact same extraction.
set -euo pipefail
cd "$1/proofs/lean"
# Remove only the discharger. Require the normalized length goal to remain open.
sed '/^  verificable_each vrml$/d' VerificableProof.lean > Without.lean
status=0
timeout 120 lake env lean Without.lean >without.log 2>&1 || status=$?
cat without.log
test "$status" -eq 1
test "$(grep -c 'error: unsolved goals' without.log)" -eq 2
test "$(grep -c 'error:' without.log)" -eq 2
grep -q '⊢ .*length < 4097#u32.*length ≤ 4096#u32' without.log

# Independent baseline with no Vermilion imports.
sed -e '/^import Vermilion/d' -e '/^set_option trace.vrml/d' -e 's/^  verificable_each vrml$/  verificable_each grind/' VerificableProof.lean > Baseline.lean
sed 's/^import VerificableProof$/import Baseline/' Check.lean > CheckBaseline.lean
timeout 120 lake env lean -DwarningAsError=true -o .lake/build/lib/lean/Baseline.olean Baseline.lean
timeout 120 lake env lean -DwarningAsError=true CheckBaseline.lean | tee baseline.log
test "$(grep -c '^VERIFICABLE CHECKED subject\.' baseline.log)" -eq 2
