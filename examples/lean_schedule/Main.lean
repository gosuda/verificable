module

import Refund
meta import Refund -- shake: keep (needed by lean --run)

open Lean Refund

/-- A graph request and a batch of replay requests both use `Refund.model`.
    A replay receives only the actions the scheduler actually chose. -/
public def main (args : List String) : IO Unit := do
  let [method, funds, a, b, request] := args
    | throw (IO.userError "expected method, initial balance, two amounts and request")
  let method ← match method with
    | "split" => pure Method.split
    | "cas" => pure Method.cas
    | "mutex" => pure Method.mutex
    | _ => throw (IO.userError "unknown method")
  let nat := fun (s : String) => do
    let some n := s.toNat? | throw (IO.userError "expected a natural number")
    pure n
  let m := model ⟨method, ← nat funds, ← nat a, ← nat b⟩
  if request == "graph" then
    IO.println (← IO.ofExcept (m.graph 64)).compress
  else
    let paths : List (List String) ← IO.ofExcept (Json.parse request >>= fromJson?)
    IO.println (toJson (← IO.ofExcept (paths.mapM m.replay))).compress
