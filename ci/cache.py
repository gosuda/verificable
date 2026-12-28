"""Compare independent installed CLI calls on a fresh runner."""
import json
import os
import subprocess
import sys
import time
from pathlib import Path


def check(ok, message):
    if not ok:
        raise SystemExit(message)


def run(label):
    workspace = Path(sys.argv[1]) / label
    command = ["cargo", "verificable", "--verbose", "--keep", str(workspace), "cases/packet.rs"]
    external = workspace.parent / "unrelated-lake-store"
    env = os.environ.copy()
    if label == "warm":
        env.update(LAKE_ARTIFACT_CACHE="true", LAKE_RESTORE_ARTIFACTS="true",
                   LAKE_CACHE_DIR=str(external))
    print("$", *command, flush=True)
    start = time.monotonic()
    output = subprocess.run(command, env=env, text=True, stdout=subprocess.PIPE, check=True).stdout
    print(output, end="")
    print(f"{label} elapsed {time.monotonic() - start:.2f} s", flush=True)
    check(output.count(" mode=contracts\n") == 2, "expected two explicit contract proofs")
    inventory = json.loads((workspace / "selection.json").read_text())
    inc, valid = inventory["targets"]
    check(inc["precondition"] == {"status": "witness", "inputs": [{"name": "x", "value": "0"}]}
          and valid["precondition"] == {"status": "absent"}, "invalid assumption inventory")
    check(not any(t["normalized_postcondition"] for t in inventory["targets"]),
          "existing packet contracts must remain byte-identical")
    check((workspace / "src/lib.rs").read_bytes() == Path("cases/packet.rs").read_bytes(),
          "packet source changed")
    check(not external.exists(), "verification touched the caller's external Lake artifact store")
    build = (workspace / "build.log").read_text()
    for line in build.splitlines():
        if "Built " in line and any(p in line for p in (
            "Subject.Extraction", "Built Audit ", "Vermilion.Obligations", "Built Hax ", "Built Aeneas "
        )):
            print(line)
    check("Built Subject.Extraction " in build and "Built Audit " in build,
          "expected a fresh extraction and audit module")
    check((workspace / "prove.log").read_text().count("[vrml.ladder] discharged by grind") == 5,
          "missing Vermilion discharges")
    check((workspace / "audit.log").read_text().count("VERIFICABLE CHECKED subject.") == 2,
          "missing audit")
    check((workspace / "replay.log").read_text().strip() == "replaying VerificableProof",
          "missing kernel replay")
    return workspace.resolve(), output


def snapshot(workspace, root):
    lake = workspace / "proofs/lean/.lake"
    packages = lake / "packages"
    objects = {
        "hax": packages / "hax/.lake/build/lib/lean/Hax.olean",
        "aeneas": packages / "aeneas/backends/lean/.lake/build/lib/lean/Aeneas.olean",
        "mathlib": packages / "mathlib/.lake/build/lib/lean/Mathlib/Tactic/Linarith.olean",
        "vrml": lake / "build/lib/lean/Vermilion/Obligations.olean",
    }
    result = {}
    for name, path in objects.items():
        resolved = path.resolve(strict=True)
        check(resolved.is_relative_to(root), f"{name} outside the dependency cache")
        stat = path.stat()
        result[name] = (resolved, stat.st_dev, stat.st_ino, stat.st_size, stat.st_mtime_ns)
        print(f"{name} {resolved.relative_to(root)} inode={stat.st_ino} "
              f"bytes={stat.st_size} mtime_ns={stat.st_mtime_ns}")
    return result


xdg = Path(os.getenv("XDG_CACHE_HOME", ""))
cache = ((xdg if xdg.is_absolute() else Path.home() / ".cache") / "verificable").resolve()
check(not cache.exists(), "requires a disposable runner with an empty Verificable cache")
cold, first = run("good")
before = snapshot(cold, cache)
warm, second = run("warm")
after = snapshot(warm, cache)
check(before == after, "one or more shared objects were rebuilt")
check(first == second, "verification results differ")
for relative in [
    "src/lib.rs", "extract.log", "prove.log", "audit.log", "replay.log",
    "proofs/lean/llbc/subject.llbc", "proofs/lean/Subject/Extraction/Funs.lean",
    "proofs/lean/VerificableProof.lean", "proofs/lean/Check.lean",
    "proofs/lean/.lake/build/lib/lean/Subject/Extraction.olean",
    "proofs/lean/.lake/build/lib/lean/Audit.olean",
    "proofs/lean/.lake/build/lib/lean/VerificableProof.olean",
]:
    for directory in [cold, warm]:
        check((directory / relative).resolve(strict=True).is_relative_to(directory),
              f"{relative} escaped the fresh workspace")
    check(not (cold / relative).samefile(warm / relative), f"shared subject data in {relative}")
print("Reused four common objects. Both runs built private subjects and checked fresh proofs.")
