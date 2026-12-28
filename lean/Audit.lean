import Lean

namespace Verificable
open Lean

/-- Look up the kernel's actual declaration. Require exactly the original
    specification applied to all bound arguments in order, with no more premises. -/
def audit (fn : Name) (arity : Nat) (hasPre : Bool) : Elab.Command.CommandElabM Unit := do
  let env := (← getEnv).checked.get
  let spec := Name.str fn "spec"
  let proof := Name.str spec "proof"
  let some (.thmInfo thm) := env.find? proof | throwError "missing theorem {proof}"
  let mut target := thm.type
  for _ in [:arity] do
    unless target.isForall do throwError "missing binder in {proof}"
    target := target.bindingBody!
  unless target.isAppOfArity spec arity &&
      target.getAppArgs == (Array.range arity).reverse.map mkBVar do
    throwError "wrong theorem type for {proof}"
  let some (.defnInfo decl) := env.find? spec | throwError "missing definition {spec}"
  let mut definitions := #[fn, Name.str fn "post"]
  if hasPre then definitions := definitions.push (Name.str fn "pre")
  for n in definitions do
    let some (.defnInfo _) := env.find? n | throwError "missing concrete definition {n}"
  let deps := decl.value.getUsedConstants
  unless deps.contains fn && deps.contains (.str fn "post") &&
      deps.contains (.str fn "pre") == hasPre do
    throwError "incomplete extraction for {spec}"
  let axioms ← collectAxioms proof
  for ax in axioms do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      throwError "unapproved axiom {ax} in {proof}"
  IO.println s!"VERIFICABLE CHECKED {proof} {String.intercalate "," (axioms.toList.map toString)}"

end Verificable

open Lean Elab Tactic in
elab "verificable_goals " fn:str " => " generate:tactic : tactic => do
  evalTactic generate
  let goals ← getUnsolvedGoals
  if goals.isEmpty then throwError "no residual verification conditions for {fn.getString}"
  IO.println s!"VERIFICABLE GOALS {fn.getString} {goals.length}"
  for goal in goals do
    logInfo (← Meta.ppGoal goal)

-- Keep the unused-tactic linter enabled. Lean flags all_goals on a
-- singleton, and the number of conditions is only known after hax_mvcgen.
open Lean Elab Tactic in
elab "verificable_each " action:tactic : tactic => do
  let goals ← getUnsolvedGoals
  if goals.isEmpty then throwError "no goals to discharge"
  if goals.length == 1 then evalTactic action
  else evalTactic (← `(tactic| all_goals $action:tactic))
