import Subject.Extraction
import Lean
import Hax
open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM

-- Reduce both the re-extracted implementation and its untouched Rust
-- postcondition at the witness, independently of the failed tactic search.
theorem rejected_boundary :
    subject.valid_length 4096#u32 = ok false ∧
    subject.valid_length.post 4096#u32 false = ok false ∧
    subject.valid_length.post 4096#u32 true = ok true :=
  ⟨rfl, rfl, rfl⟩

-- Eliminate the two generated triples at their concrete return values.
theorem refutes_contract : ¬ subject.valid_length.spec 4096#u32 := by
  intro h
  have post := (triple_iff_post_of_eq_ok
    (P := fun b => (subject.valid_length.post 4096#u32 b).holds)
    rejected_boundary.1).mp h
  have impossible : false = true :=
    (triple_iff_post_of_eq_ok (x := ok (false = true)) (v := false = true)
      (P := fun p : Prop => p) rfl).mp post
  exact Bool.false_ne_true impossible

#print axioms rejected_boundary
#print axioms refutes_contract
run_cmd do
  for name in #[`rejected_boundary, `refutes_contract] do
    for ax in ← Lean.collectAxioms name do
      unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
        throwError "unexpected assumption {ax} in {name}"
