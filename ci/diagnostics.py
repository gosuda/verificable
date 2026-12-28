"""Run deterministic stream mutations through the production Lean entrypoint."""
import json
import os
import subprocess
import tempfile
from itertools import permutations
from pathlib import Path


def message(level, text, file="VerificableProof.lean"):
    return json.dumps({"fileName": file, "severity": level, "data": text})


def streams():
    reason = "vrml: no ladder rung closed the goal (tried [grind,\n omega])"
    exhausted = message("error", reason)
    yield "ERROR", []  # No diagnostics at all cannot attest to a proof.
    yield "CLEAN", [message("information", exhausted)]
    yield "ERROR", [message("error", "unexpected: " + reason)]
    malformed = [
        message("error", "unknown identifier"),
        message("warning", reason),
        message("error", reason, "Unrelated.lean"),
        message("error", reason[:-2]),
        message("error", 42),
        '{"severity":"error"}',
        exhausted[:-1],
        "unstructured tool output",
    ]
    for size in (0, 16383, 16384, 16385, 25000):
        padding = message("information", "x" * size)
        yield "CLEAN", [padding]
        yield "OPEN", [padding, exhausted]
        yield "OPEN", [exhausted, padding]
        yield "OPEN", [exhausted, padding, exhausted]
        for bad in malformed:
            for records in permutations((exhausted, padding, bad)):
                yield "ERROR", records


# Compile the actual module once. Only the loop over independent files lives
# in the test driver. Each file still goes through main with a single path.
with tempfile.TemporaryDirectory() as tmp:
    root = Path(tmp)
    expected = []
    for i, (verdict, records) in enumerate(streams()):
        expected.append(verdict)
        (root / str(i)).write_text("\n".join(records) + "\n")
    subprocess.run(["lean", "-o", root / "Diagnostics.olean", "Diagnostics.lean"],
                   check=True, timeout=90)
    driver = root / "Batch.lean"
    driver.write_text(f"""import Diagnostics
def runAll : IO Unit := do
  let some dir ← IO.getEnv "DIAGNOSTIC_CASES" | throw (IO.userError "missing cases")
  for i in [:{len(expected)}] do
    main [dir ++ "/" ++ toString i]
#eval runAll
""")
    result = subprocess.run(
        ["lean", driver], env={**os.environ, "LEAN_PATH": tmp, "DIAGNOSTIC_CASES": tmp},
        timeout=120, stdout=subprocess.PIPE, text=True,
    )
    if result.returncode:
        raise SystemExit(result.stdout[-1200:])
    actual = [line.removeprefix("DIAGNOSTICS ") for line in result.stdout.splitlines()
              if line.startswith("DIAGNOSTICS ")]
    if len(actual) != len(expected):
        raise SystemExit(f"received {len(actual)} classifications for {len(expected)} streams")
    for i, (wanted, got) in enumerate(zip(expected, actual)):
        if wanted != got:
            raise SystemExit(f"stream {i} expected {wanted}, received {got}")
print(f"{len(expected)} Lean diagnostic cases passed across sizes, permutations and malformed records")
