import Lean
import Hax

namespace Verificable
open Aeneas.Std Std.Do

-- Lean coerces a successful Bool to a Prop under `.holds`. Failure and
-- divergence cannot satisfy either predicate. A failed precondition thus
-- leaves the execution outside the guarantee of the guarded spec.
private theorem holds_iff (p : RustM Bool) : p.holds ↔ p = .ok true := by
  change (Aeneas.Std.bind p fun b => RustM.ok (b = true)).holds ↔ _
  cases p with
  | ret b => simp [RustM.holds, Triple, WP.wp, PredTrans.apply]
  | vis i k => cases i; simp [RustM.holds, Triple, WP.wp, PredTrans.apply]
  | div => simp [RustM.holds, Triple, WP.wp, PredTrans.apply]

-- The left sides are templates elaborated without importing the subject.
-- The right sides state what the kernel proves about the extracted parts.
private theorem total_iff {α : Type} (program : RustM α) (post : α → RustM Bool) :
    (⦃ ⌜ True ⌝ ⦄ program ⦃ ⇓ r => ⌜ (post r).holds ⌝ ⦄) ↔
    ∃ r, program = .ok r ∧ post r = .ok true := by
  rw [triple_iff_exists_ok]
  simp only [holds_iff]

private theorem guarded_iff {α : Type} (pre : RustM Bool) (program : RustM α)
    (post : α → RustM Bool) :
    (pre.holds → ⦃ ⌜ True ⌝ ⦄ program ⦃ ⇓ r => ⌜ (post r).holds ⌝ ⦄) ↔
    (pre = .ok true → ∃ r, program = .ok r ∧ post r = .ok true) :=
  imp_congr (holds_iff pre) (total_iff program post)

open Lean Elab.Command

private def getDefinition (n : Name) : CommandElabM DefinitionVal := do
  let some (.defnInfo d) := (← getEnv).checked.get.find? n
    | throwError "missing concrete definition {n}"
  unless d.levelParams.isEmpty && d.safety == .safe do
    throwError "unexpected definition {n}"
  return d

/-- Link the actual spec to successful execution of the extracted function and
    contracts. Their correspondence to the Rust source is a separate check. -/
def auditSpec (fn : Name) (arity : Nat) (hasPre : Bool) : CommandElabM Unit := do
  let program ← getDefinition fn
  let spec ← getDefinition (fn ++ `spec)
  let post ← getDefinition (fn ++ `post)
  let mut binders := #[]
  let mut out := program.type
  for _ in [:arity] do
    let .forallE x t body .default := out | throwError "missing input of {fn}"
    binders := binders.push (x, t)
    out := body
  unless out.isAppOfArity ``RustM 1 do throwError "unexpected result of {fn}"
  let result := out.appArg!
  let bindInputs := fun e => binders.foldr (fun (x, t) b => mkLambda x .default t b) e
  let forallInputs := fun e => binders.foldr (fun (x, t) b => mkForall x .default t b) e
  let inputs := (Array.range arity).reverse.map mkBVar
  let apply := fun n => mkAppN (mkConst n) inputs
  let predicateType := mkApp (mkConst ``RustM [0]) (mkConst ``Bool)
  unless spec.type == forallInputs (mkSort 0) &&
      post.type == forallInputs (mkForall `r .default result predicateType) do
    throwError "wrong spec or postcondition type for {fn}"

  let mut params := #[result]
  if hasPre then
    let pre ← getDefinition (fn ++ `pre)
    unless pre.type == forallInputs predicateType do throwError "wrong precondition type for {fn}"
    params := params.push (apply pre.name)
  else if ((← getEnv).checked.get.find? (fn ++ `pre)).isSome then
    throwError "unexpected precondition for {fn}"
  params := params.push (apply fn) |>.push (apply post.name)
  let rule := if hasPre then ``guarded_iff else ``total_iff
  let some (.thmInfo thm) := (← getEnv).checked.get.find? rule
    | throwError "missing spec rule {rule}"
  let_expr Iff lhs rhs := thm.type.getForallBody.instantiateRev params
    | throwError "invalid spec rule {rule}"
  -- Compare before unfolding. Even an ignored argument must be passed in
  -- order. A definitional equality by itself could erase such a mistake.
  unless spec.value == bindInputs lhs do
    throwError "wrong spec assembly for {fn}"

  let proof := spec.name ++ `correspondence
  liftCoreM <| addDecl <| .thmDecl {
    «name» := proof
    levelParams := []
    type := forallInputs (mkApp2 (mkConst ``Iff) (apply spec.name) rhs)
    value := bindInputs (mkAppN (mkConst rule) params)
  }
  -- addDecl can check asynchronously and recover from an error with an axiom.
  let some (.thmInfo _) := (← getEnv).checked.get.find? proof
    | throwError "unchecked spec correspondence for {fn}"
  for ax in ← collectAxioms proof do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      throwError "unapproved axiom {ax} in {proof}"
  IO.println s!"VERIFICABLE SPEC {fn}"

end Verificable
