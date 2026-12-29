"""Check Quota contract changes against an independent baseline, without registration."""
import json
import re
import subprocess
import tempfile
from pathlib import Path

from contract_baseline import check_theorem


original = (Path(__file__).resolve().parents[1] / "demo/quota/quota.rs").read_text()
reserve, cancel = "Quota::try_reserve", "Quota::cancel"


def edit(before, after, count=1):
    if original.count(before) != count:
        raise SystemExit(f"Expected {count} occurrences of {before!r} in the quota demo")
    return original.replace(before, after)


def changed_post(target, current):
    def post(source):
        reservation, cancellation = re.findall(r"#\[hax_lib::ensures\((.*?)\)\]", source, re.S)
        return reservation if target == reserve else cancellation
    return dict(target=target, kind="ensures", before=post(original), after=post(current))


def run(case, source, status, code, *args):
    (work / "new.rs").write_text(source)
    proc = subprocess.run(["cargo", "verificable", *args, "new.rs"], cwd=work,
                          text=True, stdout=subprocess.PIPE)
    report = json.loads(proc.stdout)
    if (type(report["exit_code"]) is not int
            or (proc.returncode, report["exit_code"], report["status"]) != (code, code, status)):
        raise SystemExit(f"{case}: exit {proc.returncode}, expected {status} ({code}): {report}")
    if (work / "old.rs").read_text() != original or (work / "new.rs").read_text() != source:
        raise SystemExit(f"{case}: CLI changed an input file")
    return report


def replay(case, proof, status):
    expected = [reserve, cancel] if status == "verified" else []
    if (proof["status"] != status or type(proof["replayed"]) is not int
            or proof["replayed"] != len(expected)
            or [t["target"] for t in proof["theorems"]] != expected
            or any(t["mode"] != "contracts" for t in proof["theorems"])):
        raise SystemExit(f"{case}: expected {status} for {expected}: {proof}")
    for theorem in proof["theorems"]:
        method = theorem["target"].removeprefix("Quota::")
        check_theorem(theorem, f"verificable_method_51756f7461_{method}",
                      requires=False, method=True)
    print(f"{case}: {status}, replayed={proof['replayed']}", flush=True)


def compare(case, source, change, status="review_required", code=5, recheck=None):
    args = ["compare", "--baseline", "old.rs", "--json"]
    if recheck:
        args.append("--recheck")
    report = run(case, source, status, code, *args)
    if (report["review_required"] is not bool(change) or report["implication"] != "unknown"
            or report["changes"] != ([change] if change else [])
            or report["baseline_scope"] != "file" or report["current_scope"] != "file"):
        raise SystemExit(f"{case}: unexpected contract comparison: {report}")
    replay(f"{case} ({status}, exit={code})", report["recheck"], recheck or "not_requested")


with tempfile.TemporaryDirectory() as folder:
    work = Path(folder)
    (work / "old.rs").write_text(original)
    restricted = edit("pub fn try_reserve", "#[hax_lib::requires(amount != 1)]\n    pub fn try_reserve")
    pre = dict(target=reserve, kind="requires", before=None, after="amount != 1")
    compare("excluded input", restricted, pre)

    cleared = "&& future(self).reserved == 0"
    weaker = edit(cleared + "\n                && future(self).generation == self.generation", cleared)
    removed = changed_post(cancel, weaker)
    compare("missing state guarantee", weaker, removed)

    # Only the implementation has a newline after the amount test.
    equivalent = edit("if amount > 0\n", "if amount != 0\n")
    compare("equivalent body", equivalent, None, "unchanged", 0, "verified")

    # The new implementation and contract agree but both reject a one-unit request.
    paired = edit("amount > 0", "amount > 1", 2)
    current = run("new contract alone", paired, "verified", 0, "--json")
    replay("new contract alone", current, "verified")
    compare("one-unit request", paired, changed_post(reserve, paired), "open_goals", 1, "open_goals")
    compare("original state guarantee", weaker, removed, recheck="verified")
