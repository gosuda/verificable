import VerificableProof
import Audit

open Lean in
def checkCall (wrapper method : Name) (arity : Nat) : Elab.Command.CommandElabM Unit := do
  let env := (← getEnv).checked.get
  let some (.defnInfo fn) := env.find? wrapper | throwError "no definition {wrapper}"
  let some (.defnInfo _) := env.find? method | throwError "no definition {method}"
  unless fn.value.getUsedConstants.contains method do
    throwError "{wrapper} does not call {method}"
  IO.println s!"VERIFIED CALL {wrapper} -> {method}"
  Verificable.audit wrapper arity false

#print axioms subject.verificable_method_52656164696e67_get.spec.proof
run_cmd checkCall `subject.verificable_method_52656164696e67_get `subject.Reading.get 1
#print axioms subject.reading_contract.spec.proof
run_cmd checkCall `subject.reading_contract `subject.Reading.get 1
#print axioms subject.verificable_method_4163636f756e74_set.spec.proof
run_cmd checkCall `subject.verificable_method_4163636f756e74_set `subject.Account.set 3
