module

public import Lean.Data.Json

/-! Finite, deterministic models for `verificable::testing::schedule::lean`.
The action list covers the entire type. Only `step` decides availability.
The scheduler receives opaque snapshots and a dense row for every state. -/

namespace Schedule
open Lean

public structure Model (σ ι : Type) where
  initial : σ
  actions : List ι
  covers : ∀ a, a ∈ actions
  label : ι → String
  step : σ → ι → Option σ
  done : σ → Bool
  failed : σ → Bool
  snapshot : σ → String

variable {σ ι : Type}

/-- Execute a finite prefix. A disabled operation invalidates the whole prefix. -/
@[expose] public def run (step : σ → ι → Option σ) (s : σ) : List ι → Option σ
  | [] => some s
  | a :: rest => (step s a).bind fun t => run step t rest

namespace Model

variable (m : Model σ ι)

private def labels : Except String (List String) := do
  let names := m.actions.map m.label
  if names.contains "" || names.eraseDups.length != names.length then
    throw "empty or conflicting action label"
  return names

private def ready (s : σ) : Except String (List String) := do
  let enabled := m.actions.filter fun a => (m.step s a).isSome
  if m.done s != enabled.isEmpty then
    throw "finished state with enabled actions or unfinished state without actions"
  if m.failed s && !m.done s then throw "failure must be a terminal state"
  return (enabled.map m.label).mergeSort

/-- Bound the number of distinct states, independently of Rust's path and step limits.
    Deduplicate actual states, never snapshots. Rust checks the encoding for collisions. -/
private def collect [DecidableEq σ] (fuel : Nat) (seen pending : List σ) :
    Except String (List σ) := do
  match pending with
  | [] => return seen
  | s :: todo =>
    match fuel with
    | 0 => throw "state limit exceeded"
    | n + 1 =>
      let next := (m.actions.filterMap (m.step s)).eraseDups.filter fun t => !seen.contains t
      collect n (seen ++ next) (todo ++ next)
termination_by structural fuel

/-- Index zero is the initial state. Each column is either disabled (null) or
    a successor index. A missing column is never interpreted as disabled. -/
public def graph [DecidableEq σ] (maxStates : Nat) : Except String Json := do
  let names ← m.labels
  let states ← m.collect maxStates [m.initial] [m.initial]
  let rows ← states.mapM fun s => do
    let ready ← m.ready s
    let targets := m.actions.map fun a => (m.step s a).map (fun t => states.idxOf t)
    return Json.arr #[toJson (m.snapshot s), toJson (m.done s), toJson (m.failed s),
      toJson ready, toJson targets]
  return Json.arr #[toJson names, toJson rows]

/-- Recompute observations from the selected labels alone, without the graph.
    Include every runnable set, forced moves, the final snapshot and verdict. -/
public def replay (choices : List String) : Except String Json := do
  let _ ← m.labels
  let mut s := m.initial
  let mut decisions := #[]
  let mut states := #[m.snapshot s]
  for choice in choices do
    let ready ← m.ready s
    let some a := m.actions.find? (fun a => m.label a == choice)
      | throw "unknown action"
    let some t := m.step s a | throw "disabled or trailing action"
    decisions := decisions.push (toJson (ready, choice))
    states := states.push (m.snapshot t)
    s := t
  let _ ← m.ready s
  unless m.done s do throw "incomplete trace"
  return Json.arr #[toJson decisions, toJson states, toJson (m.failed s)]

end Model
end Schedule
