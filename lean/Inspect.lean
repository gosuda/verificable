-- Run only after the three successful replays. Check imports both proof
-- modules. Read the declarations from the kernel environment, without
-- elaborating any user-supplied expressions or printing theorem bodies.
import Check
import Lean

open Lean Elab.Command

set_option pp.fullNames true
set_option pp.funBinderTypes true
set_option pp.beta false
set_option pp.proofs true
set_option pp.deepTerms true
set_option pp.maxSteps 100000
set_option maxHeartbeats 4000000
set_option maxRecDepth 4096

private def renderClaim (e : Expr) : CommandElabM String := do
  let text := (← liftTermElabM (Meta.ppExpr e)).pretty
  if text.contains '⋯' then throwError "incomplete declaration rendering"
  return text

private def inspectClaim (label : String) : CommandElabM Json := do
  let n := label.toName
  let env := (← getEnv).checked.get
  let some info := env.find? n | throwError "missing declaration {n}"
  unless info.name.toString == label do throwError "unexpected declaration {info.name}"
  let mut deps := info.type.getUsedConstantsAsSet
  let mut value := ""
  let mut axioms := #[]
  let kind ← match info with
    | .thmInfo _ => do
      axioms ← collectAxioms n
      pure "theorem"
    | .defnInfo d => do
      value ← renderClaim d.value
      for dep in d.value.getUsedConstants do deps := deps.insert dep
      pure "definition"
    | _ => throwError "unexpected declaration kind for {n}"
  let names := fun (xs : Array Name) => toJson <| (xs.map toString).qsort
  return Json.mkObj [
    ("name", toJson label), ("kind", toJson kind),
    ("type", toJson (← renderClaim info.type)), ("value", toJson value),
    ("dependencies", names deps.toArray), ("axioms", names axioms)]

run_cmd do
  let mut rows := #[]
  let mut bytes := 0
  for label in ← IO.FS.lines "Inspect.names" do
    let row := (← inspectClaim label).compress
    bytes := bytes + row.utf8ByteSize + 1
    if bytes > 4 * 1024 * 1024 then throwError "oversized declaration listing"
    rows := rows.push row
  for row in rows do IO.println row
