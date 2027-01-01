"""Check the repository registration and the evidence from a single full test run."""
import os
import re
from pathlib import Path
import subprocess
import sys


def check(condition, reason):
    if not condition:
        raise SystemExit(reason)


def registration(lines, count, *, allow_reuse):
    marks = [line for line in lines if line.startswith(("replayed ", "reused "))]
    check(len(marks) == 2, "missing or duplicate replay counts")
    totals = []
    for label, line in zip(("replayed", "reused"), marks):
        match = re.fullmatch(label + r" (0|[1-9][0-9]{0,8}) theorem\(s\)", line)
        check(match, "malformed replay counts")
        totals.append(int(match[1]))
    replayed, reused = totals
    check(count > 0 and replayed + reused == count, "wrong theorem total")
    check(allow_reuse or reused == 0, "expected a fresh kernel replay")
    print(f"Registration checked. New kernel replays {replayed}, reused theorems {reused}.")


def self_accounting(lines, allow_reuse):
    # The reviewed base CLI regenerates tests/verificable.rs exactly.
    # Its historical marker is the total number of theorem records.
    # Require independent runtime accounting inside this test's output.
    marker = "---- verify_source stdout ----"
    check(lines.count(marker) == 1, "missing or duplicate registration output")
    block = []
    for line in lines[lines.index(marker) + 1:]:
        if line.startswith(("---- ", "successes:", "test result:")):
            break
        if line.startswith("verificable: incremental "):
            block.append(line)
    check(len(block) == 1, "missing or duplicate incremental accounting")
    match = re.fullmatch(
        r"verificable: incremental executed=([0-3]) reused=([0-3]) bypassed=([0-3]) "
        r"stored=([0-3]) replayed_now=([0-3]) reused_theorems=([0-3])", block[0])
    check(match, "malformed incremental accounting")
    ran, hits, bypassed, stored, replayed, reused = map(int, match.groups())
    check(stored <= ran and hits <= reused and ran + bypassed <= replayed
          and bool(hits) == bool(reused) and bool(ran + bypassed) == bool(replayed),
          "contradictory incremental accounting")
    registration([f"replayed {replayed} theorem(s)", f"reused {reused} theorem(s)"],
                 3, allow_reuse=allow_reuse)


def test_log(path, allow_reuse):
    lines = Path(path).read_text(encoding="utf-8-sig").splitlines()
    unix = "test verify_source ... ok"
    windows = "test registration_requires_wsl ... ok"
    notice = "registration checked. Run proofs in Linux under WSL."
    replays = [s for s in lines if s.startswith(("replayed ", "reused "))]
    proofs = [s for s in lines if s.startswith("subject.") and ".spec.proof goals=" in s]
    if os.name == "nt":
        check(lines.count(windows) == lines.count(notice) == 1, "missing Windows registration check")
        check(unix not in lines and not proofs and not replays, "unexpected native Windows proof")
        return
    check(lines.count(unix) == 1 and windows not in lines, "expected one repository proof test")
    check(sum(s.startswith("accumulate_goals precondition=witness ") for s in lines) == 1,
          "missing accumulator precondition check")
    check(sorted(proofs) == [
        "subject.accumulate_goals.spec.proof goals=4 closed_by=vrml",
        "subject.complete_records.spec.proof goals=8 closed_by=vrml",
        "subject.complete_trace.spec.proof goals=5 closed_by=vrml",
    ], "missing or unexpected repository theorem")
    check(replays == ["replayed 3 theorem(s)"], "missing registered theorem total")
    self_accounting(lines, allow_reuse)


if __name__ == "__main__":
    allow = os.environ.get("VERIFICABLE_INCREMENTAL", "on") == "on"
    if len(sys.argv) == 4 and sys.argv[1] == "--theorems":
        registration(Path(sys.argv[3]).read_text().splitlines(), int(sys.argv[2]), allow_reuse=allow)
    else:
        test_log(sys.argv[1], allow)
        # Compare tracked files to HEAD and catch new backups or duplicate tests.
        changed = subprocess.check_output([
            "git", "status", "--porcelain", "--", "Cargo.toml", "Cargo.lock", "src/proof/evidence.rs", "tests",
        ], text=True)
        check(not changed, f"Registration changed the checkout:\n{changed}")
