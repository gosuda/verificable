#!/usr/bin/env bash
# Remove vrml for maximum alone, preserving every other proof and the extraction.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
cd "$1/proofs/lean"
cat Subject/Extraction/{Funs,Specs}.lean VerificableProof.lean ../../prove.log
awk '
  /^  verificable_goals "maximum"/ { drop = 1 }
  drop && /^    using "vrml"$/ { drop = 0; print "    using \"skip\""; next }
  { print }
' VerificableProof.lean > WithoutMaximum.lean
test "$(grep -c '^    using "vrml"$' WithoutMaximum.lean)" -eq 5
status=0
timeout 120 lake env lean -DwarningAsError=true WithoutMaximum.lean > without-maximum.log 2>&1 || status=$?
cat without-maximum.log
test "$status" -eq 1
test "$(grep -c 'error:' without-maximum.log)" -eq 1
grep -Eq '^WithoutMaximum\.lean:[0-9]+:[0-9]+: error: unsolved goals$' without-maximum.log
# The comparison appears in the hypotheses. Each impossible branch has
# false = true as its conclusion, printed by both the error and trace_state.
grep -Fq ': subject < other' without-maximum.log
grep -Fq ': ¬other ≥ subject' without-maximum.log
grep -Fxq '⊢ false = true' without-maximum.log
for log in ../../prove.log without-maximum.log; do
  grep -Fxq 'VERIFICABLE GOALS maximum 4' "$log"
done
test "$(grep -Fc '[vrml.ladder] discharged by grind' ../../prove.log)" -eq 14
test "$(grep -Fc '[vrml.ladder] discharged by grind' without-maximum.log)" -eq 10

python3 "$here/compare_tactics.py" maximum
