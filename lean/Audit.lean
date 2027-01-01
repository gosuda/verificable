import Lean

namespace Verificable
open Lean

-- A source leaf has no calls to other subject functions. In particular, an
-- unqualified RustM.ok can resolve to a local Percent.ok. A tuple pattern
-- compiles to a matcher of its own, which is not a source declaration.
private def checkLeaf (env : Environment) (ns : Name) (decl : DefinitionVal)
    (expected : Array Name := #[]) : Elab.Command.CommandElabM Unit := do
  for dep in decl.value.getUsedConstants do
    if ns.isPrefixOf dep && !expected.contains dep && !env.isProjectionFn dep &&
        !Meta.isMatcherCore env dep then
      if let some (.defnInfo _) := env.checked.get.find? dep then
        throwError "unexpected reference to {dep} in {decl.name}"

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
  let mut contract := #[]
  for n in definitions do
    let some (.defnInfo part) := env.find? n | throwError "missing concrete definition {n}"
    if n != fn then contract := contract.push part
  let deps := decl.value.getUsedConstants
  unless deps.contains fn && deps.contains (.str fn "post") &&
      deps.contains (.str fn "pre") == hasPre do
    throwError "incomplete extraction for {spec}"
  -- A captured name in the contract would change what the theorem says.
  for part in contract do checkLeaf (← getEnv) fn.getPrefix part
  checkLeaf (← getEnv) fn.getPrefix decl definitions
  let axioms ← collectAxioms proof
  for ax in axioms do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      throwError "unapproved axiom {ax} in {proof}"
  IO.println s!"VERIFICABLE CHECKED {proof} {String.intercalate "," (axioms.toList.map toString)}"

-- Rebuild the expected receiver and the projections from the returned
-- receiver together. Consume one argument per scalar leaf, even if the same
-- structure occurs twice. The depth limit matches the Rust field resolver.
private def receiverLayout (env : Environment) (owner : Name) (args : Array Expr)
    (root : Expr) (depth : Nat) : Option (Expr × Array Expr) :=
  match depth with
  | 0 => none
  | depth + 1 => do
    let info ← getStructureInfo? env owner
    let some (.ctorInfo ctor) := env.checked.get.find? (owner ++ `mk) | failure
    let mut sig := ctor.type
    let mut state := mkConst ctor.name
    let mut leaves := #[]
    for field in info.fieldNames do
      guard sig.isForall
      let .const ty _ := sig.bindingDomain! | failure
      let value := mkApp (mkConst (owner ++ field)) root
      if ty.getPrefix == owner.getPrefix then
        let (inner, projections) ← receiverLayout env ty (args.extract leaves.size) value depth
        state := mkApp state inner
        leaves := leaves ++ projections
      else
        let arg ← args[leaves.size]?
        state := mkApp state arg
        leaves := leaves.push value
      sig := sig.bindingBody!
    guard (!leaves.isEmpty && sig.isConstOf owner)
    return (state, leaves)

-- Aeneas returns the final receiver alone for a unit write, or a pair of
-- the result and final receiver for a value-returning write. In either case
-- the innermost continuation binder (#0) must supply *every* output field.
private def returnsState (k : Expr) (fields : Array Expr)
    (hasResult : Bool) : Bool := Id.run do
  let mut next := k
  if hasResult then
    unless next.isAppOfArity `Aeneas.Std.uncurry 4 && next.appArg!.isLambda do return false
    next := next.appArg!.bindingBody!
  unless next.isLambda do return false
  let ret := next.bindingBody!
  unless ret.isAppOfArity `Aeneas.Std.RustM.ok 2 do return false
  let result := if hasResult then mkBVar 1 else mkConst ``Unit.unit
  let expected := #[result] ++ fields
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
  let args := (Array.range wrapper.type.getForallArity).reverse.map mkBVar
  let mut inputs := args
  let mut fields := #[]
  if flat then
    let some (state, projections) := receiverLayout env owner args (mkBVar 0) 16
      | return false
    fields := projections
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
        returnsState body.appArg! fields pair
  -- Associated functions and whole-receiver getters forward their inputs
  -- unchanged. A flattened shared receiver was reconstructed above.
  return body == call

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

-- Match the pinned extractor's unsigned literal before reduction. The final
-- argument is its range proof, checked by Lean when elaborating the term.
private def scalarLiteral (e : Expr) (ty : Name) (n : Nat) : Bool :=
  e.isAppOfArity (ty ++ `ofNat) 2 &&
  (e.getArg! 0).isAppOfArity ``OfNat.ofNat 3 &&
  (e.getArg! 0).getArg! 1 == .lit (.natVal n)

private def loopReturn (e : Expr) (ctor : Name) (result : Expr := mkBVar 0) : Bool :=
  e.isAppOfArity `Aeneas.Std.RustM.ok 2 && e.appArg!.isAppOfArity ctor 3 &&
    e.appArg!.appArg! == result

-- Both loop forms require a total specification. In particular a continuation
-- cannot use the divergence alternative of Aeneas.Std.loop_spec.
private def loopDefinitions (fn : Name) (arity : Nat) :
    Elab.Command.CommandElabM (DefinitionVal × DefinitionVal × DefinitionVal) := do
  let env ← getEnv
  let kernel := env.checked.get
  let .str ns label := fn | throwError "invalid loop function {fn}"
  let iter := Name.str ns (label ++ "_loop")
  let some (.defnInfo decl) := kernel.find? fn | throwError "missing function {fn}"
  let some (.defnInfo spec) := kernel.find? (fn ++ `spec) | throwError "missing spec {fn}"
  let some (.defnInfo loopDef) := kernel.find? iter | throwError "missing loop {iter}"
  let some (.defnInfo body) := kernel.find? (iter ++ `body) | throwError "missing body {iter}"
  let args := (Array.range arity).reverse.map mkBVar
  let statement := spec.value.getLambdaBody
  -- A precondition introduces one extra binder in the implication's body.
  let mut triple := statement
  let mut program := mkAppN (mkConst fn) args
  if statement.isForall then
    unless statement.bindingDomain!.getUsedConstants.contains (fn ++ `pre) do
      throwError "unexpected loop premise for {fn}"
    triple := statement.bindingBody!
    program := program.liftLooseBVars 0 1
  unless triple.isAppOfArity `Std.Do.Triple 7 && triple.getArg! 4 == program &&
      triple.appArg!.isAppOfArity `Std.Do.PostCond.noThrow 3 do
    throwError "expected total loop specification for {fn}"
  checkLeaf env ns body
  return (decl, loopDef, body)

/-- Check the original bound and seed and the wiring of one extracted loop. -/
def auditLoop (fn : Name) (width : String) (bound : Nat) (argument : Bool)
    (start : Nat) (ascending : Bool) (step : Nat) : Elab.Command.CommandElabM Unit := do
  let arity := if argument then 2 else 1
  let (decl, loopDef, body) ← loopDefinitions fn arity
  let args := (Array.range arity).reverse.map mkBVar
  let ty := Name.str `Aeneas.Std width
  let call := decl.value.getLambdaBody
  unless decl.type.getForallArity == arity && bound < arity && call.isAppOfArity loopDef.name 2 &&
      call.getArg! 0 == args[bound]! do
    throwError "wrong loop bound for {fn}"
  if argument then
    unless start < arity && start != bound && call.appArg! == args[start]! do
      throwError "wrong loop start argument for {fn}"
  else
    unless scalarLiteral call.appArg! ty start do throwError "wrong loop start literal for {fn}"
  let run := loopDef.value.getLambdaBody
  unless loopDef.type.getForallArity == 2 && run.isAppOfArity `Aeneas.Std.loop 4 &&
      (run.getArg! 0).isConstOf ty && (run.getArg! 1).isConstOf ty &&
      run.appArg! == mkBVar 0 && (run.getArg! 2).isLambda &&
      (run.getArg! 2).bindingBody! == mkApp2 (mkConst body.name) (mkBVar 2) (mkBVar 0) do
    throwError "wrong loop wiring for {fn}"
  let branch := body.value.getLambdaBody
  unless body.type.getForallArity == 2 && branch.isAppOfArity ``ite 5 do
    throwError "unexpected loop body for {fn}"
  let test := branch.getArg! 1
  let more := branch.getArg! 3
  unless test.isAppOfArity (if ascending then ``LT.lt else ``GT.gt) 4 &&
      test.getArg! 2 == mkBVar 0 && test.appArg! == mkBVar 1 &&
      more.isAppOfArity `Aeneas.Std.bind 4 && more.appArg!.isLambda &&
      loopReturn more.appArg!.bindingBody! `Aeneas.Std.ControlFlow.cont &&
      loopReturn branch.appArg! `Aeneas.Std.ControlFlow.done do
    throwError "wrong loop guard or return for {fn}"
  let update := more.getArg! 2
  unless update.isAppOfArity (if ascending then ``HAdd.hAdd else ``HSub.hSub) 6 &&
      update.getArg! 4 == mkBVar 0 && scalarLiteral update.appArg! ty step do
    throwError "wrong loop update for {fn}"
  IO.println s!"VERIFICABLE LOOP {fn}"

-- The two checked operations can be written in either order. For
-- `i + step < n`, Aeneas reuses the successful sum on the true branch.
inductive BalanceOrder where
  | indexFirst | balanceFirst | inGuard
  deriving BEq

private def balancePair (ty : Name) (i remaining : Nat) : Expr :=
  mkApp4 (mkConst ``Prod.mk [0, 0]) (mkConst ty) (mkConst ty) (mkBVar i) (mkBVar remaining)

private def balanceWiring (env : Environment) (ty : Name) (run : Expr) (body : Name) :
    Bool := Id.run do
  unless run.isAppOfArity `Aeneas.Std.loop 4 &&
      run.getArg! 0 == mkApp2 (mkConst ``Prod [0, 0]) (mkConst ty) (mkConst ty) &&
      (run.getArg! 1).isConstOf ty && run.appArg! == balancePair ty 1 0 &&
      (run.getArg! 2).isLambda do return false
  -- fun pair => match pair with | (i, remaining) => body n i remaining
  let split := (run.getArg! 2).bindingBody!
  let some matcher := split.getAppFn.constName? | return false
  unless Meta.isMatcherCore env matcher && split.getAppNumArgs == 3 &&
      split.getArg! 1 == mkBVar 0 do return false
  let k := split.appArg!
  return k.isLambda && k.bindingBody!.isLambda &&
    k.bindingBody!.bindingBody! == mkApp3 (mkConst body) (mkBVar 5) (mkBVar 1) (mkBVar 0)

-- Each checked bind puts its result at #0, shifting earlier binders by one.
private def afterStep (e : Expr) (ty op : Name) (place amount : Nat) : Option Expr := do
  guard (e.isAppOfArity `Aeneas.Std.bind 4 && e.appArg!.isLambda)
  let update := e.getArg! 2
  guard (update.isAppOfArity op 6 && update.getArg! 4 == mkBVar place &&
    scalarLiteral update.appArg! ty amount)
  return e.appArg!.bindingBody!

/-- Check the exact initial call, loop state, guard, checked arithmetic,
    continuation and exit value before accepting a two-variable proof. -/
def auditBalance (fn : Name) (width : String) (increment decrement : Nat)
    (order : BalanceOrder) (returnIndex : Bool) : Elab.Command.CommandElabM Unit := do
  let (decl, loopDef, body) ← loopDefinitions fn 1
  let ty := Name.str `Aeneas.Std width
  let call := decl.value.getLambdaBody
  unless decl.type.getForallArity == 1 && call.isAppOfArity loopDef.name 3 &&
      call.getArg! 0 == mkBVar 0 && scalarLiteral (call.getArg! 1) ty 0 &&
      call.appArg! == mkBVar 0 do
    throwError "wrong balance arguments for {fn}"
  unless loopDef.type.getForallArity == 3 && body.type.getForallArity == 3 &&
      balanceWiring (← getEnv) ty loopDef.value.getLambdaBody body.name do
    throwError "wrong balance wiring for {fn}"
  let mut branch := body.value.getLambdaBody
  let shift := if order == .inGuard then 1 else 0
  if order == .inGuard then
    let some rest := afterStep branch ty ``HAdd.hAdd 1 increment
      | throwError "wrong balance guard addition for {fn}"
    branch := rest
  unless branch.isAppOfArity ``ite 5 do throwError "missing balance guard for {fn}"
  let test := branch.getArg! 1
  let index := if order == .inGuard then mkBVar 0 else mkBVar 1
  unless test.isAppOfArity ``LT.lt 4 && test.getArg! 2 == index &&
      test.appArg! == mkBVar (2 + shift) do
    throwError "wrong balance guard for {fn}"
  let result := mkBVar (if returnIndex then 1 + shift else shift)
  unless loopReturn branch.appArg! `Aeneas.Std.ControlFlow.done result do
    throwError "wrong balance result for {fn}"
  let more := branch.getArg! 3
  let first := match order with
    | .indexFirst => afterStep more ty ``HAdd.hAdd 1 increment
    | .balanceFirst => afterStep more ty ``HSub.hSub 0 decrement
    | .inGuard => some more
  let some next := first | throwError "wrong first balance step for {fn}"
  let (last, pair) := if order == .balanceFirst then
      (afterStep next ty ``HAdd.hAdd 2 increment, balancePair ty 0 1)
    else (afterStep next ty ``HSub.hSub 1 decrement, balancePair ty 1 0)
  let some ret := last | throwError "wrong second balance step for {fn}"
  unless loopReturn ret `Aeneas.Std.ControlFlow.cont pair do
    throwError "wrong balance continuation for {fn}"
  IO.println s!"VERIFICABLE LOOP {fn}"

/-- A direct call must be the entire body. Compare zero-based Rust argument
    positions to the Lean binders without unfolding or simplifying the call. -/
def auditDirect (caller callee : Name) (arity : Nat) (positions : Array Nat)
    (dependencies : Array Name := #[]) :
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
  checkLeaf env caller.getPrefix helper dependencies
  let indices := String.intercalate "," (positions.toList.map toString)
  IO.println s!"VERIFICABLE CALL {caller} {callee} {indices}"

-- Do not memoize this traversal. Equal subterms can denote distinct
-- occurrences, and every occurrence must be accounted for.
private def abstractSites (names shared : Array Name) (e : Expr) (depth : Nat) :
    StateT (Nat × Array Name) Elab.Command.CommandElabM Expr := do
  match e with
  | .const n _ =>
    if !names.contains n then return e
    let (i, seen) ← get
    let some offset := (names.extract i names.size).idxOf? n
      | throwError "unexpected call to {n} at site {i}"
    set (i + offset + 1, seen.push n)
    let pos := if shared.contains n then names.idxOf n else i + offset
    return mkBVar (depth + names.size - 1 - pos)
  | .app f a =>
    return mkApp (← abstractSites names shared f depth) (← abstractSites names shared a depth)
  | .lam x t b bi => return .lam x t (← abstractSites names shared b (depth + 1)) bi
  | .letE x t v b nondep =>
    return .letE x t (← abstractSites names shared v depth)
      (← abstractSites names shared b (depth + 1)) nondep
  | .mdata d b => return .mdata d (← abstractSites names shared b depth)
  | .proj n i b => return .proj n i (← abstractSites names shared b depth)
  | _ => return e

private def opened (fn label : Name) (sites shared : Array Name) (exact : Bool) :
    Elab.Command.CommandElabM DefinitionVal := do
  let env := (← getEnv).checked.get
  let some (.defnInfo decl) := env.find? fn | throwError "missing caller {fn}"
  let (body, (_, seen)) ← (abstractSites sites shared decl.value 0).run (0, #[])
  unless !sites.isEmpty && sites.all seen.contains && (!exact || seen == sites) do
    throwError "missing calls in {fn}"
  let mut value := body
  let mut ty := decl.type
  for n in sites.reverse do
    let some (.defnInfo helper) := env.find? n | throwError "missing helper {n}"
    value := mkLambda `callee .default helper.type value
    ty := mkForall `callee .default helper.type ty
  return { decl with «name» := label, type := ty, value }

private def callBodies (fn : Name) (sites : Array Name) :
    Elab.Command.CommandElabM (DefinitionVal × DefinitionVal) := do
  let env ← getEnv
  let some (.defnInfo decl) := env.checked.get.find? fn | throwError "missing caller {fn}"
  checkLeaf env fn.getPrefix decl sites
  let source := fun (n : Name) => Name.str `Verificable.Source n.getString!
  let model := fun n => source n ++ `body
  -- Aeneas can reuse a prior result. Only for such a helper, use one
  -- arbitrary function across its occurrences. Equality must still hold
  -- for every interpretation, including failures and guarded calls.
  let (_, (_, seen)) ← (abstractSites sites #[] decl.value 0).run (0, #[])
  let shared := sites.filter fun n => sites.count n != seen.count n
  let actual ← opened fn (source fn ++ `extractedCalls) sites shared false
  let expected ← opened (model fn) (source fn ++ `sourceCalls)
    (sites.map model) (shared.map model) true
  return (actual, expected)

/-- Keep the original functions intact. Compare their entire computations
    again with arbitrary RustM functions in place of the calls. -/
def prepareSites (fn : Name) (sites : Array Name) : Elab.Command.CommandElabM Unit := do
  let (actual, expected) ← callBodies fn sites
  for decl in #[actual, expected] do
    Elab.Command.liftCoreM <| addDecl <| .defnDecl decl
    Elab.Command.liftCoreM <| enableRealizationsForConst decl.name

def auditSites (fn : Name) (sites : Array Name) : Elab.Command.CommandElabM Unit := do
  let env := (← getEnv).checked.get
  let (actual, expected) ← callBodies fn sites
  for d in #[actual, expected] do
    let some (.defnInfo checked) := env.find? d.name | throwError "missing {d.name}"
    unless checked.type == d.type && checked.value == d.value do
      throwError "wrong call abstraction in {d.name}"
  let proof := expected.name.getPrefix ++ `calls_eq
  let some (.thmInfo thm) := env.find? proof | throwError "missing {proof}"
  unless thm.type.isAppOfArity ``Eq 3 && thm.type.getArg! 1 == mkConst actual.name &&
      thm.type.appArg! == mkConst expected.name do
    throwError "wrong call correspondence for {fn}"
  for ax in ← collectAxioms proof do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      throwError "unapproved axiom {ax} in {proof}"
  for callee in sites, i in [:sites.size] do
    IO.println s!"VERIFICABLE SITE {fn} {i} {callee}"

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
    -- Reparse a single name, then report errors at its original use in
    -- the proof file. The parser's own input always starts on line one.
    let step : TSyntax `tactic := ⟨syntaxTree.copyHeadTailInfoFrom tacticName.raw⟩
    -- all_goals on a singleton triggers the unused-tactic linter.
    if goals.length == 1 then evalTactic step
    else evalTactic (← `(tactic| all_goals $step:tactic))
  unless (← getUnsolvedGoals).isEmpty do return
  unless ← initial.isAssigned do
    throwError "incomplete discharge for {fn.getString}"
  let proof ← instantiateMVars (mkMVar initial)
  if proof.hasExprMVar then throwError "unassigned proof for {fn.getString}"
  IO.println s!"VERIFICABLE CLOSED {fn.getString} {stage} 1 {goals.length} {closer}"
