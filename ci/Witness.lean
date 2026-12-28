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
  ⟨rfl,
   Aeneas.Std.bind_ok true (fun b => ok (decide (false = b))),
   Aeneas.Std.bind_ok true (fun b => ok (decide (true = b)))⟩

-- Eliminate the two generated triples at their concrete return values.
theorem refutes_contract : ¬ subject.valid_length.spec 4096#u32 := by
  intro h
  have post := (triple_iff_post_of_eq_ok
    (P := fun b => (subject.valid_length.post 4096#u32 b).holds)
    rejected_boundary.1).mp h
  have result :
      Aeneas.Std.bind (subject.valid_length.post 4096#u32 false)
        (fun b => ok (b = true)) = ok (false = true) := by
    rw [rejected_boundary.2.1, Aeneas.Std.bind_ok]
  have impossible : false = true :=
    (triple_iff_post_of_eq_ok (P := fun p : Prop => p) result).mp post
  exact Bool.false_ne_true impossible

#print axioms rejected_boundary
#print axioms refutes_contract
run_cmd do
  let deps ← Lean.collectAxioms `refutes_contract
  unless deps.all (fun ax => #[`propext, `Classical.choice, `Quot.sound].contains ax) do
    throwError "unexpected assumption in {deps}"
