"""Check a single JSON result from an existing end-to-end proof run."""
import json
import sys
from pathlib import Path


case, path = sys.argv[1:]
result = json.loads(Path(path).read_text())
status, code, scope = {
    "packet": ("verified", 0, "file"),
    "boundary": ("open_goals", 1, "file"),
    "mixed": ("partial", 4, "partial"),
}[case]
assert (result["status"], result["exit_code"], result["scope"]) == (status, code, scope)
assert result["verified"] is (code == 0) and result["file_verified"] is (code == 0)
assert not result["strict"] and not result["blockers"]
assert bool(result["excluded"]) == (case == "mixed")
targets = ["create_tx_sequence"] if case == "mixed" else ["increment", "valid_length"]
assert [t["name"] for t in result["targets"]] == targets
proofs = result["theorems"]
assert result["replayed"] == len(proofs) == (0 if case == "boundary" else len(targets))
assert result["rungs"] == (["grind"] * 7 if case == "packet" else [])
if code:
    assert result["error"]["kind"] == status
else:
    assert result["error"] is None
for proof, name in zip(proofs, targets):
    assert (proof["target"], proof["name"]) == (name, f"subject.{name}.spec.proof")
    # A result must state what it assumes next to the theorem.
    assert proof["precondition"] == (
        {"status": "witness", "inputs": [{"name": "x", "value": "0"}]}
        if name == "increment" else {"status": "absent"}
    )
    assert proof["mode"] == ("panic-freedom" if case == "mixed" else "contracts")
    assert proof["goals"] == {"increment": 4, "valid_length": 3, "create_tx_sequence": 0}[name]
    assert proof["closed_by"] == ("hax_mvcgen" if case == "mixed" else "vrml")
    assert set(proof["axioms"]) <= {"propext", "Classical.choice", "Quot.sound"}
print(status, code, scope, "replayed", result["replayed"], "goals", [p["goals"] for p in proofs])
