"""Check the repository registration and the evidence from a single full test run."""
import os
from pathlib import Path
import subprocess
import sys


def check(condition, reason):
    if not condition:
        raise SystemExit(reason)


def test_log(path):
    lines = Path(path).read_text(encoding="utf-8-sig").splitlines()
    unix = "test verify_source ... ok"
    windows = "test registration_requires_wsl ... ok"
    notice = "registration checked. Run proofs in Linux under WSL."
    replays = [s for s in lines if s.startswith("replayed ")]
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
    check(replays == ["replayed 3 theorem(s)"], "missing repository proof replay")


test_log(sys.argv[1])
# Compare tracked files to HEAD and catch new backups or duplicate tests.
changed = subprocess.check_output([
    "git", "status", "--porcelain", "--", "Cargo.toml", "Cargo.lock", "src/proof/evidence.rs", "tests",
], text=True)
check(not changed, f"Registration changed the checkout:\n{changed}")
