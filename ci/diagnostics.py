"""Exercise the classification boundary without depending on solver timing."""
import json
import subprocess
import tempfile
from pathlib import Path


def message(level, text):
    return json.dumps({"fileName": "VerificableProof.lean", "severity": level, "data": text})


exhausted = message("error", "vrml: no ladder rung closed the goal (tried [grind, omega])")
other = message("error", "unknown identifier")
padding = message("information", "x" * 25000)
with tempfile.TemporaryDirectory() as tmp:
    path = Path(tmp) / "messages.log"
    for verdict, lines in [
        ("OPEN", [exhausted, padding]),
        ("OPEN", [padding, exhausted]),
        ("ERROR", [other, padding, exhausted]),
        ("ERROR", [exhausted, padding, other]),
        ("ERROR", [exhausted, "unstructured tool output"]),
        ("ERROR", [message("error", "unexpected: " + exhausted)]),
        ("CLEAN", [message("information", exhausted)]),
    ]:
        path.write_text("\n".join(lines) + "\n")
        result = subprocess.run(
            ["lean", "--run", "Diagnostics.lean", str(path)],
            check=True, timeout=60, capture_output=True, text=True,
        )
        if result.stdout.splitlines()[-1] != f"DIAGNOSTICS {verdict}":
            raise SystemExit(f"diagnostic classification failed for {verdict}")
print("7 diagnostic controls passed, including mixed failures and long transcripts")
