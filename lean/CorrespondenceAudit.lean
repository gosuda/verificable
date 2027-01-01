import Lean

namespace Verificable
open Lean Elab.Command

private def sourceTheorem (n : Name) : CommandElabM TheoremVal := do
  let some (.thmInfo thm) := (← getEnv).checked.get.find? n
    | throwError "missing source theorem {n}"
  for ax in ← collectAxioms n do
    unless #[`propext, `Classical.choice, `Quot.sound].contains ax do
      throwError "unapproved axiom {ax} in {n}"
  return thm

-- Combine the independently checked statements into a theorem about the
-- original model. In particular the existential result contains the final
-- mutable state, and excludes both panic and divergence.
private def proveSource (fn src : Name) (hasPre : Bool) : CommandElabM Unit := do
  let proof := mkIdent (fn ++ `spec.proof)
  let bridge := mkIdent (fn ++ `spec.correspondence)
  let correct := mkIdent (src ++ `correct)
  let arity := (← sourceTheorem proof.getId).type.getForallArity
  let vars := (Array.range arity).map fun i => mkIdent (.mkSimple s!"v{i}")
  let xs : Array Term := vars.map fun x => x
  let body := mkIdent (src ++ `body)
  let post := mkIdent (src ++ `post)
  let mut eqs := #[mkIdent (src ++ `body_eq), mkIdent (src ++ `post_eq)]
  let mut target ← `(∃ r, $body:ident $xs* = .ok r ∧
      $post:ident $xs* r = .ok true)
  if hasPre then
    let pre := mkIdent (src ++ `pre)
    target ← `($pre:ident $xs* = .ok true → $target)
    eqs := eqs.push (mkIdent (src ++ `pre_eq))
  for v in vars.reverse do target ← `(∀ $v:ident, $target)
  elabCommand (← `(theorem $correct:ident : $target := by
    intro $xs*
    have h := Iff.mp ($bridge:ident $xs*) ($proof:ident $xs*)
    rw [$[$eqs:ident],*] at h
    exact h))
  let _ ← sourceTheorem correct.getId

/-- There must be an unconditional equality of *functions*. Neither a
    proposition about particular inputs nor a proof under the precondition
    establishes that failures and outputs correspond on the entire domain. -/
def auditCorrespondence (fn : Name) (hasPre layout : Bool) : CommandElabM Unit := do
  let env ← getEnv
  let kernel := env.checked.get
  let .str ns label := fn | throwError "invalid source target {fn}"
  let src := Name.str `Verificable.Source label
  if layout then
    let _ ← sourceTheorem (Name.str `Verificable.Source ("layout_" ++ label))
  -- A shared scalar does not have a separate output in the hax signature.
  -- In a group of borrows the additional Rust caller reads all places after
  -- the original call. Check that it calls exactly this target in order.
  let observer := Name.str ns ("_verificable_after_" ++ label)
  if let some (.defnInfo caller) := kernel.find? observer then
    let thm ← sourceTheorem (src ++ `after_eq)
    let args := (Array.range caller.type.getForallArity).reverse.map mkBVar
    let body := caller.value.getLambdaBody
    unless thm.type.isAppOfArity ``Eq 3 && thm.type.getArg! 1 == mkConst observer do
      throwError "wrong post-call observation theorem for {fn}"
    let rhs := thm.type.appArg!.getLambdaBody
    unless body.isAppOfArity `Aeneas.Std.bind 4 &&
        body.getArg! 2 == mkAppN (mkConst fn) args &&
        rhs.isAppOfArity `Aeneas.Std.bind 4 &&
        rhs.getArg! 2 == mkAppN (mkConst (src ++ `body)) args do
      throwError "wrong post-call observation for {fn}"
    IO.println s!"VERIFICABLE OBSERVED {fn}"
  let mut parts := #[(fn, "body"), (fn ++ `post, "post")]
  if hasPre then parts := parts.push (fn ++ `pre, "pre")
  for (actual, part) in parts do
    let expected := Name.str src part
    let some (.defnInfo rhs) := kernel.find? expected
      | throwError "missing source definition {expected}"
    -- Data projections on whole-struct getters are allowed. A call must
    -- use the separately proved source model of the helper.
    for dep in rhs.value.getUsedConstants do
      if ns.isPrefixOf dep && !env.isProjectionFn dep then
        -- Whole-receiver getters include the input structure in the type
        -- of their first lambda binder. No other subject data is needed.
        if layout && rhs.type.isForall && rhs.type.bindingDomain!.isConstOf dep &&
            (getStructureInfo? env dep).isSome then
          continue
        throwError "reference to extraction {dep} in {expected}"
    let thm ← sourceTheorem (Name.str src (part ++ "_eq"))
    unless thm.type.isAppOfArity ``Eq 3 && thm.type.getArg! 1 == mkConst actual &&
        thm.type.appArg! == mkConst expected do
      throwError "wrong source correspondence for {actual}"
  proveSource fn src hasPre
  IO.println s!"VERIFICABLE CORRESPONDENCE {fn}"

end Verificable
