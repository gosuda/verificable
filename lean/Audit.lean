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

/-- A wrapper specification must depend on an actual call to the requested
    method, with both definitions supplied by this extraction. -/
def auditCall (wrapper callee : Name) : Elab.Command.CommandElabM Unit := do
  let env := (← getEnv).checked.get
  let some (.defnInfo body) := env.find? wrapper | throwError "missing wrapper {wrapper}"
  let some (.defnInfo _) := env.find? callee | throwError "missing method {callee}"
  unless body.value.getUsedConstants.contains callee do
    throwError "{wrapper} does not call {callee}"
  IO.println s!"VERIFICABLE METHOD {wrapper} {callee}"

end Verificable

-- A single tactic owns normalization and optional discharge so that a goal
-- already closed by hax_mvcgen never calls (or claims to have called) vrml.
open Lean Elab Tactic in
elab "verificable_goals " fn:str " => " generate:tactic
    " using " tacticName:str : tactic => do
  let [initial] ← getUnsolvedGoals | throwError "expected one input goal"
  let stage := (generate.raw.reprint.getD "").trimAscii.toString
  evalTactic generate
  let goals ← getUnsolvedGoals
  IO.println s!"VERIFICABLE GOALS {fn.getString} {goals.length}"
  for goal in goals do
    logInfo (← Meta.ppGoal goal)
  let mut closer := stage
  unless goals.isEmpty do
    -- Parse the named tactic only when it will actually run. This keeps
    -- the unused-tactic linter enabled on fully normalized proofs.
    closer := tacticName.getString
    unless ["vrml", "grind", "skip"].contains closer do throwError "unexpected discharger"
    let .ok syntaxTree := Parser.runParserCategory (← getEnv) `tactic closer
      | throwError "unavailable discharger {closer}"
    let step : TSyntax `tactic := ⟨syntaxTree⟩
    -- all_goals on a singleton triggers the unused-tactic linter.
    if goals.length == 1 then evalTactic step
    else evalTactic (← `(tactic| all_goals $step:tactic))
  unless (← getUnsolvedGoals).isEmpty do return
  unless ← initial.isAssigned do
    throwError "incomplete discharge for {fn.getString}"
  let proof ← instantiateMVars (mkMVar initial)
  if proof.hasExprMVar then throwError "unassigned proof for {fn.getString}"
  IO.println s!"VERIFICABLE CLOSED {fn.getString} {stage} 1 {goals.length} {closer}"
