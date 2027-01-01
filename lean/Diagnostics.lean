import Lean.Data.Json

open Lean

-- Only the checker supplies the complete pinned ladder. The standalone
-- transcript classifier also accepts shorter lists (e.g. a two-rung test).
private def exhausted (data : String) (rungs : List String) : Bool := Id.run do
  let head := "vrml: no ladder rung closed the goal (tried ["
  unless data.startsWith head && data.endsWith "])" do return false
  let names := (((data.dropPrefix head).dropSuffix "])").toString.splitOn ",").map
    fun name => name.trimAscii.toString
  if rungs.isEmpty then
    return names.all fun name => !name.isEmpty && name.toList.all (fun c => c.isLower || c == '_')
  -- preferNlinarith only moves that rung to the front.
  return names == rungs || names == "nlinarith" :: rungs.erase "nlinarith"

private def point (pos : Json) : Except String Json := do
  let line ← pos.getObjValAs? Nat "line"
  let column ← pos.getObjValAs? Nat "column"
  return toJson #[line, column]

-- Preserve the boundaries of the UTF-8 messages printed below, including
-- multi-line goals, without copying their text into the location table.
-- Rust checks these ranges against the independently generated proof.
private def location (msg : Json) (file severity output : String) : Except String Json := do
  unless file == "VerificableProof.lean" && !(← msg.getObjValAs? Bool "isSilent") do
    throw "unexpected proof message"
  let kind ← msg.getObjValAs? String "kind"
  let pos ← point (← msg.getObjVal? "pos")
  let last ← msg.getObjVal? "endPos"
  let stop ← if last == .null then pure Json.null else point last
  let entry := fun tag => Json.arr #[.str tag, pos, stop, toJson output.utf8ByteSize]
  if severity == "error" && kind == "[anonymous]" then return entry "error"
  if severity == "information" then
    if kind == "trace" then return entry "trace"
    if kind == "[anonymous]" then
      if stop == .null then return entry "record"
      unless output.trimAscii.isEmpty || output.startsWith "VERIFICABLE " do
        return entry "goal"
  throw "unrecognized proof message"

/-- Decode the *entire* Lean JSON stream before producing a classification.
    A single unrelated error, warning or malformed record rules out OPEN. -/
def main (args : List String) : IO Unit := do
  let path :: rungs := args | throw (IO.userError "expected Lean JSON transcript")
  let contents ← IO.FS.readFile path
  let mut found := false
  let mut other := contents.trimAscii.isEmpty
  let mut locations := #[]
  for line in contents.splitOn "\n" do
    if line.isEmpty then continue
    let decoded : Except String (Json × String × String × String) := do
      let msg ← Json.parse line
      return (msg, ← msg.getObjValAs? String "severity",
              ← msg.getObjValAs? String "fileName",
              ← msg.getObjValAs? String "data")
    match decoded with
    | .error _ =>
      IO.println line
      other := true
    | .ok (msg, severity, file, data) =>
      let output := if severity == "information" then data else s!"{file}: {severity}: {data}"
      IO.println output
      locations := locations.push ((location msg file severity output).toOption.getD .null)
      if severity != "information" then
        if severity == "error" && file == "VerificableProof.lean" && exhausted data rungs then
          found := true
        else
          other := true
  let verdict := if other then "ERROR" else if found then "OPEN" else "CLEAN"
  if verdict == "OPEN" then
    IO.println s!"VERIFICABLE LOCATIONS {(Json.arr locations).compress}"
  IO.println s!"DIAGNOSTICS {verdict}"
