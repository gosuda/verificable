module

import Proofs -- shake: keep (#print axioms)
meta import Schedule -- shake: keep (#guard)

#print axioms Refund.sharedStep
#print axioms Refund.conservation
#print axioms Refund.casApproves
#print axioms Refund.mutexApproves
#print axioms Refund.doubleApproval
#print axioms Refund.retryThenDecline
#print axioms Refund.noDoubleApproval
#print axioms Refund.retryThenApprove

-- A second model exercises the adapter without any refund-specific assumptions.
private def count : Schedule.Model Nat Bool where
  initial := 2
  actions := [false, true]
  covers := by intro b; cases b <;> decide
  label b := if b then "B" else "A"
  step n _ := if n = 0 then none else some (n - 1)
  done n := n == 0
  failed _ := false
  snapshot := toString

#guard (count.graph 3).isOk
#guard !(count.graph 2).isOk
#guard !({ count with label := fun _ => "x" }.graph 3).isOk
#guard !({ count with done := fun _ => false }.graph 3).isOk
#guard !({ count with done := fun _ => true }.graph 3).isOk
#guard !({ count with failed := fun _ => true }.graph 3).isOk
#guard (count.replay ["B", "A"]).isOk
#guard !(count.replay ["A"]).isOk
#guard !(count.replay ["A", "B", "B"]).isOk
#guard !(count.replay ["A", "unknown"]).isOk
