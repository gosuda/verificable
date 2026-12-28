#!/usr/bin/env bash
set -euo pipefail
cd "$RUNNER_TEMP/subject/proofs/lean"
cp "$GITHUB_WORKSPACE"/ci/method-lean/{VerificableProof,Check}.lean .
timeout 180 lake env lean -DwarningAsError=true -o .lake/build/lib/lean/VerificableProof.olean VerificableProof.lean | tee prove.log
timeout 120 lake env lean -DwarningAsError=true Check.lean | tee audit.log
test "$(grep -c '^METHOD GOALS ' prove.log)" = 3
test "$(grep -c '^VERIFICABLE CHECKED ' audit.log)" = 3
test "$(grep -c '^VERIFIED CALL ' audit.log)" = 3
timeout 120 lake env leanchecker -v VerificableProof | tee replay.log
grep -Fxq 'replaying VerificableProof' replay.log
sha256sum -c extraction.sha256
