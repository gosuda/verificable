import Lean.Data.Json

open Lean

/-- Decode the *entire* Lean JSON stream before producing a classification.
    A single unrelated error, warning or malformed record rules out OPEN. -/
def main (args : List String) : IO Unit := do
  let [path] := args | throw (IO.userError "expected Lean JSON transcript")
  let contents ← IO.FS.readFile path
  let mut exhausted := false
  let mut other := contents.trimAscii.isEmpty
  for line in contents.splitOn "\n" do
    if line.isEmpty then continue
    let decoded : Except String (String × String × String) := do
      let msg ← Json.parse line
      return (← msg.getObjValAs? String "severity",
              ← msg.getObjValAs? String "fileName",
              ← msg.getObjValAs? String "data")
    match decoded with
    | .error _ =>
      IO.println line
      other := true
    | .ok (severity, file, data) =>
      if severity == "information" then
        IO.println data
      else
        IO.println s!"{file}: {severity}: {data}"
        if severity == "error" && file == "VerificableProof.lean" &&
            data.startsWith "vrml: no ladder rung closed the goal (tried [" &&
            data.endsWith "])" then
          exhausted := true
        else
          other := true
  let verdict := if other then "ERROR" else if exhausted then "OPEN" else "CLEAN"
  IO.println s!"DIAGNOSTICS {verdict}"
