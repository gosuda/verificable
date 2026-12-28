#!/usr/bin/env bash
# Remove vrml for maximum alone, preserving every other proof and the extraction.
set -euo pipefail
cd "$1/proofs/lean"
cat Subject/Extraction/{Funs,Specs}.lean VerificableProof.lean ../../prove.log
awk '
  /^  verificable_goals "maximum"/ { drop = 1 }
  drop && /^  all_goals vrml$/ { drop = 0; next }
  { print }
' VerificableProof.lean > WithoutMaximum.lean
test "$(grep -c '^  all_goals vrml$' WithoutMaximum.lean)" -eq 5
status=0
timeout 120 lake env lean WithoutMaximum.lean > without-maximum.log 2>&1 || status=$?
cat without-maximum.log
test "$status" -eq 1
test "$(grep -c 'error:' without-maximum.log)" -eq 1
grep -q 'error: unsolved goals' without-maximum.log
grep -Eq '^⊢ .*(subject|other)' without-maximum.log
test "$(grep -c 'vrml.ladder\] discharged by ' ../../prove.log)" -gt \
     "$(grep -c 'vrml.ladder\] discharged by ' without-maximum.log)"
