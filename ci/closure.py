"""Compare the packet proof's Mathlib dependencies with a warm cache get.

Run python3 -B ci/closure.py "$RUNNER_TEMP/warm" after ci/cache.py on a
trusted runner. Or pass a packet workspace retained with --fresh --keep.
Keep the same XDG_CACHE_HOME and CI setting. The Rust test holds the
normal Lake lock and uses private logs. It never stores a reuse decision.

The smaller list removes roots that other roots import. It must select
the same downloads. The indexed timings assume a trusted list from an
earlier success. They cover package inputs, module sources and installed
outputs, then add the download archives. Discovery and the first digest
are separate. A match cannot authenticate the initial build.
The byte counts describe the files read by the comparison. Measure transfers,
disk allocation and proofs separately. This experiment cannot skip a proof.
Each CLOSURE line carries JSON. The last JSON line includes all trials and
their medians in seconds. Times exclude compilation of the test and lock waits.
"""
import argparse
import json
import os
from pathlib import Path
from statistics import median
import subprocess
import tempfile

import cache


PROBE = r"""
import Cache.Hashing
import Lean.Elab.ParseImportsFast

open Cache.IO Cache.Hashing Lean

-- Stop at the first import in Mathlib's cache. Use Mathlib's own parser
-- and dependency map for the rest of each path.
def directImports : CacheM (Std.HashMap Name System.FilePath) := do
  let sp := (← read).srcSearchPath
  let mut seen : Std.HashSet Name := ∅
  let mut direct : Std.HashMap Name System.FilePath := ∅
  let mut queue := [`Check]
  for _ in [:10000] do
    let mod :: tail := queue | break
    queue := tail
    unless seen.contains mod do
      seen := seen.insert mod
      if isPartOfMathlibCache mod then
        direct := direct.insert mod (← findLean sp mod)
      else unless [`Lean, `Init, `Std, `Lake].contains mod.getRoot do
        let source ← findLean sp mod
        let header ← parseImports' (← IO.FS.readFile source) mod.toString
        queue := header.imports.toList.map (·.module) ++ queue
  unless queue.isEmpty do throw <| IO.userError "too many imports"
  return direct

def main (args : List String) : IO Unit := CacheM.run do
  let roots ← parseArgs ("get" :: args)
  let direct ← directImports
  let memo ← getHashMemo (roots.insertMany direct)
  let full ← memo.filterByRootModules [`Mathlib]
  let selected ← memo.filterByRootModules roots.keys
  let required ← memo.filterByRootModules direct.keys
  let mut imported : Std.HashSet Name := ∅
  for (mod, hash) in selected do
    unless required[mod]? == some hash do
      throw <| IO.userError s!"unused cache module {mod}"
    if ← needsDecompression mod hash then
      throw <| IO.userError s!"expected a complete warm cache for {mod}"
    imported := imported.insertMany memo.depsMap[mod]!
  let smaller := roots.keys.filter (!imported.contains ·)
  let reduced ← memo.filterByRootModules smaller
  unless selected == reduced do throw <| IO.userError "smaller roots changed the closure"
  let mut paths := #[]
  let mut extra := #[]
  for (mod, hash) in required do
    paths := paths.push (← findLean (← read).srcSearchPath mod).toString
    for (file, _) in ← mkBuildPaths mod do
      if file.extension != some "extra" || (← file.pathExists) then
        paths := paths.push file.toString
    if selected.contains mod then
      paths := paths.push (CACHEDIR / hash.asLTar).toString
    else
      extra := extra.push mod.toString
  IO.println <| Json.compress <| Json.mkObj [
    ("available", toJson full.size), ("selected", toJson selected.size),
    ("extra", toJson extra), ("smaller", toJson (smaller.map toString)),
    ("files", toJson paths)]
"""


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("workspace", type=Path)
    parser.add_argument("--trials", type=int, default=3)
    args = parser.parse_args()
    workspace = args.workspace.resolve(strict=True)
    if not 1 <= args.trials <= 20:
        parser.error("expected between 1 and 20 trials")
    cache.check((workspace / "src/lib.rs").read_bytes() == Path("cases/packet.rs").read_bytes(),
                "expected a fresh proof of cases/packet.rs")
    cache.check_private(workspace)
    cache.check_evidence(workspace)
    with tempfile.TemporaryDirectory(dir=workspace.parent) as tmp:
        probe = Path(tmp) / "Closure.lean"
        probe.write_text(PROBE)
        env = dict(os.environ, VERIFICABLE_CLOSURE_WORKSPACE=str(workspace),
                   VERIFICABLE_CLOSURE_PROBE=str(probe), VERIFICABLE_CLOSURE_TRIALS=str(args.trials))
        run = subprocess.run(
            ["cargo", "test", "--locked", "--release", "--lib", "project::closure::measure",
             "--", "--ignored", "--exact", "--no-capture"],
            env=env, stdout=subprocess.PIPE, text=True,
        )
        print(run.stdout, end="")
        run.check_returncode()
    rows = [json.loads(line.split("CLOSURE ", 1)[1])
            for line in run.stdout.splitlines() if "CLOSURE " in line]
    cache.check(len(rows) == args.trials + 1 and
                [row["trial"] for row in rows[1:]] == list(range(1, args.trials + 1)),
                "missing closure experiment or trials")
    cache.check_private(workspace)
    cache.check_evidence(workspace)
    manifest = json.loads(Path("lean/lake-manifest.json").read_bytes())
    print(json.dumps({
        "source": subprocess.check_output(["git", "rev-parse", "HEAD"], text=True).strip(),
        "source_modified": bool(subprocess.check_output(
            ["git", "status", "--porcelain", "--", "Cargo.toml", "Cargo.lock", "src", "lean",
             "ci/cache.py", "ci/closure.py", "cases/packet.rs"])),
        "cargo": subprocess.check_output(["cargo", "--version"], text=True).strip(),
        "rustc": subprocess.check_output(["rustc", "--version"], text=True).strip(),
        "mathlib": next(p["rev"] for p in manifest["packages"] if p["name"] == "mathlib"),
        "trials": args.trials,
        "inventory": rows[0],
        "samples": rows[1:],
        "median": {k: median(row[k] for row in rows[1:]) for k in rows[1] if k.endswith("_s")},
    }, sort_keys=True))


if __name__ == "__main__":
    main()
