import Subject.Extraction
import Hax
import Vermilion.Obligations

open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM ControlFlow Error
open Std.Do

set_option trace.vrml.ladder true
set_option maxHeartbeats 4000000
set_option vermilion.smtTimeout 10

namespace subject

theorem increment.spec.proof (x : Std.U8) : increment.spec x := by
  unfold increment.spec increment
  hax_mvcgen
  all_goals trace_state
  all_goals vrml

#print axioms increment.spec.proof

theorem valid_length.spec.proof (length : Std.U32) : valid_length.spec length := by
  unfold valid_length.spec valid_length
  hax_mvcgen
  all_goals trace_state
  all_goals vrml

#print axioms valid_length.spec.proof

end subject

-- The two Rust proofs may finish before the SMT rung. Exercise its native
-- plugin and kernel reconstruction separately, outside the Rust results.
theorem cvc5Smoke (a b c : Int) (hab : a ≤ b) (hbc : b < c) : a < c := by
  smt (trust := false) (timeout := .some 10) [hab, hbc]

#print axioms cvc5Smoke

run_cmd do
  for decl in [``subject.increment.spec.proof, ``subject.valid_length.spec.proof, ``cvc5Smoke] do
    for ax in ← Lean.collectAxioms decl do
      unless [``propext, ``Classical.choice, ``Quot.sound].contains ax do
        throwError "{decl} depends on an unexpected axiom {ax}"
