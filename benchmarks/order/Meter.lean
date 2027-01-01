import Lean

open Lean Elab Tactic

register_option order.goalBudget : Nat := {
  defValue := 100000
  descr := "Cumulative tactic budget per residual goal in thousands of raw heartbeats"
}

namespace Meter

private def emit (fields : List (String × Json)) : TacticM Unit := do
  -- The tactic state rolls back on failure. Keep the observations outside it.
  IO.println ("ORDER " ++ (Json.mkObj fields).compress)

def start (goal : MVarId) (hint : Option Bool)
    (rungs : List (String × Nat × Syntax.Tactic)) : TacticM Nat := do
  let cap := order.goalBudget.get (← getOptions) * 1000
  let declaration := (← readThe Core.Context).maxHeartbeats
  let plans ← rungs.mapM fun (name, budget, tactic) => do
    let some text := tactic.raw.reprint | throwError "missing tactic text"
    if budget == 0 then throwError "unbounded attempt"
    pure (name, budget * 1000, text)
  let statement ← goal.withContext do
    let vars := (← getLCtx).getFVarIds.map mkFVar
    let target ← instantiateMVars (← goal.getType)
    let closed ← Meta.mkForallFVars vars target (usedLetOnly := false)
    if closed.hasFVar || closed.hasExprMVar then throwError "incomplete normalized goal"
    pure (hash closed)
  emit [("goal", toJson (toString (← Meta.ppGoal goal))), ("expression", toJson statement),
        ("hint", toJson hint), ("rungs", toJson plans), ("total", toJson cap),
        ("declaration", toJson declaration)]
  return cap

-- The ladder rebases Core.Context for each attempt. Meter save, execution and
-- rollback, and charge even an unsuccessful attempt against the remaining sum.
def attempt (goal : MVarId) (name : String) (allowance : Nat) (run : TacticM Unit) :
    TacticM (Option Unit × Nat) := do
  let before ← IO.getNumHeartbeats
  let beginTime ← IO.monoNanosNow
  let saved ← Tactic.saveState
  let (outcome, timeout) ← tryCatchRuntimeEx (do pure (← tryTactic? run, false))
    fun ex => do
      saved.restore
      unless ex.isMaxHeartbeat do throw ex
      pure (none, true)
  let elapsed := (← IO.monoNanosNow) - beginTime
  let used := (← IO.getNumHeartbeats) - before
  -- Lean checks limits cooperatively. Never credit a late success.
  let late := used > allowance
  if late && outcome.isSome then saved.restore
  let closed := outcome.isSome && !late
  unless closed do
    unless (← getUnsolvedGoals) == [goal] && !(← goal.isAssigned) do
      throwError "attempt failed to restore the residual goal"
  let result := if timeout then "timeout" else if late then "overrun"
                else if closed then "closed" else "failed"
  emit [("attempt", toJson name), ("limit", toJson allowance), ("status", toJson result),
        ("heartbeats", toJson used), ("ns", toJson elapsed)]
  return (if closed then some () else none, used)

end Meter
