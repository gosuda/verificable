module

import Refund
meta import Refund -- shake: keep (needed by lean --run)

open Lean Refund

private def readModel (args : List String) : IO (Schedule.Model State Action) := do
  let [method, funds, a, b] := args
    | throw (IO.userError "expected method, initial balance and two amounts")
  let method ← match method with
    | "split" => pure Method.split
    | "cas" => pure Method.cas
    | "mutex" => pure Method.mutex
    | _ => throw (IO.userError "unknown method")
  let nat := fun (s : String) => do
    let some n := s.toNat? | throw (IO.userError "expected a natural number")
    pure n
  return model ⟨method, ← nat funds, ← nat a, ← nat b⟩

private def replays (m : Schedule.Model State Action) (request : String) : IO Json := do
  let paths : List (List String) ← IO.ofExcept (Json.parse request >>= fromJson?)
  return toJson (← IO.ofExcept (paths.mapM m.replay))

/-- One process for the entire batch. Each input produces a graph, then Rust
    sends only its chosen action lists back to the same model for direct replay. -/
private def batch : IO Unit := do
  let input ← IO.getStdin
  let output ← IO.getStdout
  repeat
    let line ← input.getLine
    if line.isEmpty then break
    let args : List String ← IO.ofExcept (Json.parse line >>= fromJson?)
    let m ← readModel args
    let graph ← IO.ofExcept (m.graph 64)
    output.putStrLn (toJson (args, graph.compress)).compress
    output.flush
    output.putStrLn (← replays m (← input.getLine)).compress
    output.flush

public def main (args : List String) : IO Unit := do
  if args == ["batch"] then return ← batch
  let [method, funds, a, b, request] := args
    | throw (IO.userError "expected method, initial balance, two amounts and request")
  let m ← readModel [method, funds, a, b]
  if request == "graph" then
    IO.println (← IO.ofExcept (m.graph 64)).compress
  else
    IO.println (← replays m request).compress
