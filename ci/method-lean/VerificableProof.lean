import Subject.Extraction
import Hax
import Vermilion.Obligations
import Audit

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM ControlFlow Error
open Std.Do
set_option trace.vrml.ladder true
set_option maxHeartbeats 4000000

-- Measure the actual residual count, including zero, before invoking vrml.
open Lean Elab Tactic in
elab "measure_goals " fn:str " => " generate:tactic : tactic => do
  evalTactic generate
  let goals ← getUnsolvedGoals
  IO.println s!"METHOD GOALS {fn.getString} {goals.length}"
  for goal in goals do
    logInfo (← Meta.ppGoal goal)
  unless goals.isEmpty do
    evalTactic (← `(tactic| verificable_each vrml))

namespace subject

theorem verificable_method_52656164696e67_get.spec.proof
    (verificable_field0 : Std.U32) :
    verificable_method_52656164696e67_get.spec verificable_field0 := by
  unfold _root_.subject.verificable_method_52656164696e67_get.spec
    _root_.subject.verificable_method_52656164696e67_get _root_.subject.Reading.get
  unfold _root_.subject.verificable_method_52656164696e67_get.post
  measure_goals "panic" => hax_mvcgen

theorem reading_contract.spec.proof (verificable_field0 : Std.U32) :
    reading_contract.spec verificable_field0 := by
  unfold _root_.subject.reading_contract.spec _root_.subject.reading_contract
    _root_.subject.Reading.get
  unfold _root_.subject.reading_contract.post
  measure_goals "read" => hax_mvcgen

theorem verificable_method_4163636f756e74_set.spec.proof
    (verificable_field0 : Std.U32) (verificable_field1 : Std.U32) (x : Std.U32) :
    verificable_method_4163636f756e74_set.spec verificable_field0
      verificable_field1 x := by
  unfold _root_.subject.verificable_method_4163636f756e74_set.spec
    _root_.subject.verificable_method_4163636f756e74_set _root_.subject.Account.set
  unfold _root_.subject.verificable_method_4163636f756e74_set.post
  measure_goals "write" => hax_mvcgen

end subject
