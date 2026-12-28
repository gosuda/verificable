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

-- Aeneas returns the final receiver alone for a unit write, or a pair of
-- the result and final receiver for a value-returning write. In either case
-- the innermost continuation binder (#0) must supply *every* output field.
private def returnsState (k : Expr) (owner : Name) (fields : Array Name)
    (hasResult : Bool) : Bool := Id.run do
  let mut next := k
  if hasResult then
    unless next.isAppOfArity `Aeneas.Std.uncurry 4 && next.appArg!.isLambda do return false
    next := next.appArg!.bindingBody!
  unless next.isLambda do return false
  let ret := next.bindingBody!
  unless ret.isAppOfArity `Aeneas.Std.RustM.ok 2 do return false
  let result := if hasResult then mkBVar 1 else mkConst ``Unit.unit
  let expected := #[result] ++ fields.map fun field =>
    mkApp (mkConst (owner ++ field)) (mkBVar 0)
  let mut tuple := ret.appArg!
  for value in expected.pop do
    unless tuple.isAppOfArity ``Prod.mk 4 && tuple.getArg! 2 == value do return false
    tuple := tuple.appArg!
  return tuple == expected.back!

-- Match the pinned extractor's term without unfolding the callee. In
-- particular, a dead reference, a call on constants or a result discarded
-- by a surrounding expression cannot stand in for the requested call.
private def forwardsCall (env : Environment) (wrapper method : DefinitionVal) : Bool := Id.run do
  unless wrapper.type.isForall && method.type.isForall do return false
  let ns := method.name.getPrefix
  -- When a method and a field share a name, Aeneas uses Type.impl.method.
  let owner := if ns == ns.getPrefix ++ `impl then ns.getPrefix else ns
  let receiver := method.type.bindingDomain!.isConstOf owner
  let flat := receiver && !wrapper.type.bindingDomain!.isConstOf owner
  let fields := ((getStructureInfo? env owner).map (·.fieldNames)).getD #[]
  let args := (Array.range wrapper.type.getForallArity).reverse.map mkBVar
  let mut inputs := args
  if flat then
    if fields.isEmpty || fields.size > args.size then return false
    let state := mkAppN (mkConst (owner ++ `mk)) (args.extract 0 fields.size)
    inputs := #[state] ++ args.extract fields.size
  unless inputs.size == method.type.getForallArity do return false
  let call := mkAppN (mkConst method.name) inputs
  let body := wrapper.value.getLambdaBody
  let ret := method.type.getForallBody
  if receiver && ret.isAppOfArity `Aeneas.Std.RustM 1 then
    let out := ret.appArg!
    let pair := out.isAppOfArity ``Prod 2 && out.appArg!.isConstOf owner
    if pair || out.isConstOf owner then
      return flat && body.isAppOfArity `Aeneas.Std.bind 4 && body.getArg! 2 == call &&
        returnsState body.appArg! owner fields pair
  -- Associated functions and whole-receiver getters forward their inputs
  -- unchanged. A flattened shared receiver was reconstructed above.
  return body == call

-- A source leaf has no calls to other subject functions. In particular, an
-- unqualified RustM.ok can resolve to a local Percent.ok.
private def checkLeaf (env : Environment) (ns : Name) (decl : DefinitionVal) :
    Elab.Command.CommandElabM Unit := do
  for dep in decl.value.getUsedConstants do
    if ns.isPrefixOf dep && !env.isProjectionFn dep then
      if let some (.defnInfo _) := env.checked.get.find? dep then
        throwError "unexpected reference to {dep} in {decl.name}"

/-- Check the actual Lean call and its wiring to the wrapper's output.
    This relies on the extracted method signature and structure layout. -/
def auditCall (wrapper callee : Name) : Elab.Command.CommandElabM Unit := do
  let env ← getEnv
  let kernel := env.checked.get
  let some (.defnInfo body) := kernel.find? wrapper | throwError "missing wrapper {wrapper}"
  let some (.defnInfo method) := kernel.find? callee | throwError "missing method {callee}"
  unless body.value.getUsedConstants.contains callee do
    throwError "{wrapper} does not call {callee}"
  unless forwardsCall env body method do
    throwError "wrong arguments or return state for {wrapper} calling {callee}"
  checkLeaf env wrapper.getPrefix method
  IO.println s!"VERIFICABLE METHOD {wrapper} {callee}"

/-- Check a scalar function for unexpected references within the extraction. -/
def auditLeaf (fn : Name) : Elab.Command.CommandElabM Unit := do
  let env ← getEnv
  let some (.defnInfo decl) := env.checked.get.find? fn | throwError "missing function {fn}"
  checkLeaf env fn.getPrefix decl

/-- A direct call must be the entire body. Compare zero-based Rust argument
    positions to the Lean binders without unfolding or simplifying the call. -/
def auditDirect (caller callee : Name) (arity : Nat) (positions : Array Nat) :
    Elab.Command.CommandElabM Unit := do
  let env ← getEnv
  let kernel := env.checked.get
  let some (.defnInfo fn) := kernel.find? caller | throwError "missing caller {caller}"
  let some (.defnInfo helper) := kernel.find? callee | throwError "missing helper {callee}"
  unless caller != callee && caller.getPrefix == callee.getPrefix &&
      fn.type.getForallArity == arity && helper.type.getForallArity == positions.size &&
      !positions.isEmpty && positions.all (· < arity) do
    throwError "invalid direct call from {caller} to {callee}"
  let args := positions.map fun i => mkBVar (arity - 1 - i)
  unless fn.value.getLambdaBody == mkAppN (mkConst callee) args do
    throwError "wrong direct call from {caller} to {callee}"
  checkLeaf env caller.getPrefix helper
  let indices := String.intercalate "," (positions.toList.map toString)
  IO.println s!"VERIFICABLE CALL {caller} {callee} {indices}"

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
