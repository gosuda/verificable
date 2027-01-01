"""Check the reviewed examples. Use --proofs for fresh Lean and PBT controls."""
import argparse
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory


HERE = Path(__file__).resolve().parent
WEAK = HERE / "weak.rs"
MINIMUM = HERE / "minimum.rs"
BOUNDARY = HERE / "boundary.rs"
REFUNDS = ("refund_zero", "refund_full")


def require(condition, message):
    if not condition:
        raise SystemExit(message)


def run(code, *args):
    result = subprocess.run(
        ["cargo", "verificable", *args, "--json"],
        env={**os.environ, "VERIFICABLE_INCREMENTAL": "off"},
        text=True, capture_output=True,
    )
    require(result.returncode == code, f"Expected exit {code} for {args}. {result.stderr}")
    report = json.loads(result.stdout)
    require(report["exit_code"] == code, "The exit code and JSON disagree.")
    return report


def challenge(source, name, examples, code):
    report = run(code, "challenge", "--examples", HERE / examples, "--function", name, source)
    require(not report["verified"] and report["implementation_mutation_score"] is None, name)
    summary = report["summary"]
    require(summary["planned"] == summary["attempted"] == len(report["mutations"]), name)
    for edit in report["mutations"]:
        if edit["status"] == "detected":
            require(edit["differences"] and edit["analysis"]["status"] == "different", name)
    print(name, report["status"], "findings", summary["findings"],
          "detected", summary["detected"], "survived", summary["survived"],
          "equivalent", summary["equivalent"])
    return report


def proof(source, names):
    report = run(0, "--fresh", source)
    require(report["file_verified"] and report["replayed"] == len(names), source)
    require([t["target"] for t in report["theorems"]] == list(names), source)
    for theorem in report["theorems"]:
        name = theorem["target"]
        require(theorem["name"] == f"subject.{name}.spec.proof", name)
        require(all(theorem["correspondence"][k] for k in ("body", "post", "spec")), name)
        require(set(theorem["axioms"]) <= {"propext", "Classical.choice", "Quot.sound"}, name)
        print("replayed", theorem["name"], "goals", theorem["goals"])


def controls():
    proof(WEAK, REFUNDS)
    proof(MINIMUM, ["refund_min"])
    proof(BOUNDARY, ["credit"])
    with TemporaryDirectory() as work:
        stronger = Path(work) / "stronger.rs"
        original = WEAK.read_bytes()
        cap = b"#[hax_lib::ensures(|r| r <= paid)]"
        exact = b"#[hax_lib::ensures(|r| r == (if requested < paid { requested } else { paid }))]"
        require(original.count(cap) == 2, "Expected exactly two cap attributes.")
        stronger.write_bytes(original.replace(cap, exact))
        report = run(1, "--fresh", stronger)
        require(report["status"] == "open_goals" and report["replayed"] == 0, stronger)
        goals = {goal["target"] for goal in report["open_goals"]["obligations"]}
        require(goals == set(REFUNDS), "Expected open goals for both refunds.")
        for name, requested in zip(REFUNDS, ("1", "0")):
            args = ("test", "--fresh", "--pbt", "--function", name)
            tested = run(6, *args, WEAK)["targets"][0]
            require(tested["status"] == "tested" and tested["methods"][0]["inputs"] == 1000, name)
            failure = run(7, *args, stronger)["targets"][0]["failure"]
            require(failure["kind"] == "ensures_violated" and failure["reproduced"], name)
            require(failure["input"] == {"paid": "1", "requested": requested}, name)
            print("reproduced", name, failure["input"], "result", failure["result"])


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--proofs", action="store_true")
    args = parser.parse_args()
    before = {f: f.read_bytes() for f in HERE.iterdir() if f.suffix in (".rs", ".json")}
    for name, actual in zip(REFUNDS, (0, 10000)):
        report = challenge(WEAK, name, "refund.json", 5)
        case = report["original"]["examples"][0]
        require(case["inputs"] == [10000, 100] and case["expected"] == 100, name)
        require(case["actual"] == actual and case["actual_accepted"], name)
        require("wrong_result" in case["findings"], name)
    report = challenge(MINIMUM, "refund_min", "refund.json", 0)
    require(report["summary"]["detected"] == 7 and report["summary"]["findings"] == 0, MINIMUM)
    report = challenge(MINIMUM, "refund_min", "partial.json", 5)
    relaxed = next(edit for edit in report["mutations"] if edit["after"] == "<=")
    require(relaxed["status"] == "survived" and not relaxed["differences"], MINIMUM)
    witness = relaxed["analysis"]["witness"]
    require(witness["result"] < min(witness["inputs"]), MINIMUM)
    report = run(8, "challenge", MINIMUM)
    require(report["summary"]["missing_oracle"] == 7 and report["summary"]["survived"] == 0, MINIMUM)
    report = challenge(BOUNDARY, "credit", "boundary.json", 5)
    require(report["summary"]["unreachable_guards"] == report["summary"]["tautologies"] == 1, BOUNDARY)
    require(any(d["reason"] == "lost_allowed_input" and d["inputs"] == [100]
                for m in report["mutations"] for d in m["differences"]), BOUNDARY)
    report = run(8, "challenge", HERE / "impossible.rs")
    require(report["status"] == "impossible", "Expected an impossible byte precondition.")
    if args.proofs:
        controls()
    require(all(f.read_bytes() == data for f, data in before.items()), "A demo input changed.")
    print("Challenge checks passed.")


if __name__ == "__main__":
    main()
