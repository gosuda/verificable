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
  IO.println s!"VERIFICABLE CORRESPONDENCE {fn}"

end Verificable
