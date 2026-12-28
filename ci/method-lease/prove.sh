#!/usr/bin/env bash
set -euo pipefail
cd "$RUNNER_TEMP/subject/proofs/lean"
shared="$GITHUB_WORKSPACE/ci/method-lean"
sed -n '1,/^namespace subject$/p' "$shared/VerificableProof.lean" > LeaseProof.lean
cat >> LeaseProof.lean <<'LEAN'

theorem verificable_method_4c65617365456e747279_floor.spec.proof
    (verificable_self : LeaseEntry) :
    verificable_method_4c65617365456e747279_floor.spec verificable_self := by
  unfold _root_.subject.verificable_method_4c65617365456e747279_floor.spec
    _root_.subject.verificable_method_4c65617365456e747279_floor
    _root_.subject.LeaseEntry.impl.floor
  unfold _root_.subject.verificable_method_4c65617365456e747279_floor.post
  measure_goals "floor-panic" => hax_mvcgen

theorem floor_contract.spec.proof (verificable_self : LeaseEntry) :
    floor_contract.spec verificable_self := by
  unfold _root_.subject.floor_contract.spec _root_.subject.floor_contract
    _root_.subject.LeaseEntry.impl.floor
  unfold _root_.subject.floor_contract.post
  measure_goals "floor-result" => hax_mvcgen
end subject
LEAN
sed '/^#print axioms/,$d; s/^import VerificableProof$/import LeaseProof/' "$shared/Check.lean" > LeaseCheck.lean
cat >> LeaseCheck.lean <<'LEAN'
#print axioms subject.verificable_method_4c65617365456e747279_floor.spec.proof
run_cmd checkCall `subject.verificable_method_4c65617365456e747279_floor `subject.LeaseEntry.impl.floor 1
#print axioms subject.floor_contract.spec.proof
run_cmd checkCall `subject.floor_contract `subject.LeaseEntry.impl.floor 1
LEAN
timeout 180 lake env lean -DwarningAsError=true -o .lake/build/lib/lean/LeaseProof.olean LeaseProof.lean
timeout 120 lake env lean -DwarningAsError=true LeaseCheck.lean
timeout 120 lake env leanchecker -v LeaseProof
sha256sum -c extraction.sha256
