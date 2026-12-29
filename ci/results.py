"""Check JSON results and retained logs from existing end-to-end proof runs."""
import json
import sys
from pathlib import Path

REPLAYS = {
    "correspondence-replay.log": "Correspondence",
    "spec-replay.log": "Check",
    "replay.log": "VerificableProof",
}


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def valid_axioms(axioms):
    return (isinstance(axioms, list) and len(axioms) == len(set(axioms))
            and set(axioms) <= {"propext", "Classical.choice", "Quot.sound"})


def check_logs(root, names):
    targets = json.loads((root / "selection.json").read_text())["targets"]
    require(names and sorted(t["name"] for t in targets) == sorted(names),
            f"{root}: unexpected proof targets")
    subjects = [f"subject.{t['extracted']}" for t in targets]
    require(len(set(subjects)) == len(targets)
            and all(type(t["requires"]) is bool and ("::" in t["name"] or t["extracted"] == t["name"])
                    for t in targets), f"{root}: inconsistent extraction inventory")
    related = []
    for subject, target in zip(subjects, targets):
        related.extend([subject, subject + ".post"])
        if target["requires"]:
            related.append(subject + ".pre")
    compiled = (root / "correspondence.log").read_text().splitlines()
    require(sorted(compiled) == sorted(f"VERIFICABLE RELATED {s}" for s in related),
            f"{root}: missing or unexpected source equalities")
    audit = (root / "audit.log").read_text().splitlines()
    checked = []
    for line in audit:
        if line.startswith("VERIFICABLE CHECKED "):
            _, _, theorem, axioms = line.split(" ", 3)
            require(valid_axioms(axioms.split(",") if axioms else []),
                    f"{root}: unexpected axioms in {theorem}")
            checked.append(theorem)
    require(sorted(checked) == sorted(f"{s}.spec.proof" for s in subjects),
            f"{root}: missing or unexpected theorem audit")
    for kind in ("SPEC", "CORRESPONDENCE"):
        prefix = f"VERIFICABLE {kind} "
        records = [line.removeprefix(prefix) for line in audit if line.startswith(prefix)]
        require(sorted(records) == sorted(subjects), f"{root}: wrong {kind} audit")
    for log, module in REPLAYS.items():
        require((root / log).read_text().splitlines() == [f"replaying {module}"],
                f"{root}: missing or unexpected {module} replay")


def check_open(root):
    # Source equalities can compile before proof search leaves an open goal.
    lines = (root / "prove.log").read_text().splitlines()
    require(lines and lines[-1] == "DIAGNOSTICS OPEN"
            and not any((root / name).exists() for name in ("audit.log", *REPLAYS)),
            f"{root}: expected an open goal without audit or replay")


def check_result(case, result):
    status, code, scope = {
        "packet": ("verified", 0, "file"),
        "boundary": ("open_goals", 1, "file"),
        "mixed": ("partial", 4, "partial"),
    }[case]
    require(type(result["exit_code"]) is int
            and (result["status"], result["exit_code"], result["scope"]) == (status, code, scope)
            and result["verified"] is (code == 0) and result["file_verified"] is (code == 0),
            f"{case}: inconsistent verification status")
    targets = ["create_tx_sequence"] if case == "mixed" else ["increment", "valid_length"]
    require(not result["strict"] and not result["blockers"]
            and bool(result["excluded"]) == (case == "mixed")
            and [t["name"] for t in result["targets"]] == targets,
            f"{case}: unexpected selection")
    proofs = result["theorems"]
    require(isinstance(proofs, list) and type(result.get("replayed")) is int
            and result["replayed"] == len(proofs) == (0 if case == "boundary" else len(targets)),
            f"{case}: wrong replay count")
    require(result["rungs"] == (["grind"] * 7 if case == "packet" else []),
            f"{case}: unexpected tactic trace")
    require(result["error"]["kind"] == status if code else result["error"] is None,
            f"{case}: inconsistent diagnostic")
    for proof, name in zip(proofs, targets):
        source = f"Verificable.Source.{name}"
        require(proof.get("name") == f"subject.{name}.spec.proof" and proof.get("correspondence") == {
            "body": f"{source}.body_eq",
            "pre": "Verificable.Source.increment.pre_eq" if name == "increment" else None,
            "post": f"{source}.post_eq",
            "spec": f"subject.{name}.spec.correspondence",
            "layout": None,
        }, f"{case}: missing or mismatched correspondence for {name}")
        assumption = ({"status": "witness", "inputs": [{"name": "x", "value": "0"}]}
                      if name == "increment" else {"status": "absent"})
        require(proof["target"] == name and proof["precondition"] == assumption
                and proof["mode"] == ("panic-freedom" if case == "mixed" else "contracts")
                and type(proof["goals"]) is int
                and proof["goals"] == {"increment": 4, "valid_length": 3, "create_tx_sequence": 0}[name]
                and proof["closed_by"] == ("hax_mvcgen" if case == "mixed" else "vrml")
                and valid_axioms(proof["axioms"]),
                f"{case}: wrong proof evidence for {name}")


if __name__ == "__main__":
    case, path, *names = sys.argv[1:]
    if case == "logs":
        check_logs(Path(path), names)
    elif case == "open":
        check_open(Path(path))
    else:
        result = json.loads(Path(path).read_text())
        check_result(case, result)
        print(result["status"], result["exit_code"], result["scope"], "replayed", result["replayed"],
              "goals", [p["goals"] for p in result["theorems"]])
