"""Check quota examples independently of the implementation and its contracts."""
import json
import shutil
import subprocess
import tempfile
from pathlib import Path


root = Path(__file__).resolve().parents[1]
original = (root / "demo/quota/quota.rs").read_text()


def changed(old, new, count=1):
    code, marker, tests = original.partition("#[cfg(test)]")
    if code.count(old) != count:
        raise SystemExit(f"Expected {count} occurrences of {old!r} in the quota demo")
    return code.replace(old, new) + marker + tests


def assumptions(work, source):
    output = subprocess.check_output(
        ["cargo", "verificable", "scan", "--json", "--", "-"],
        input=source, text=True, cwd=work,
    )
    report = json.loads(output)
    targets = report["targets"]
    if (
        report["blockers"] or report["scope"] != "file"
        or [t["name"] for t in targets] != ["Quota::try_reserve", "Quota::cancel"]
        or any(t["mode"] != "contracts" for t in targets)
    ):
        raise SystemExit(f"Unexpected quota selection: {report}")
    return [t["name"] for t in targets if t["requires"]]


def test(work, source, failure=None):
    (work / "src/lib.rs").write_text(source)
    run = subprocess.run(
        ["cargo", "test", "--locked", "--test", "intent", "--", "--color", "never"],
        cwd=work, text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
    )
    if failure is None:
        print(run.stdout, end="")
        run.check_returncode()
        return
    if not (
        run.returncode == 101
        and f"test {failure} ... FAILED" in run.stdout.splitlines()
        and "assertion `left == right` failed" in run.stdout
        and "test result: FAILED." in run.stdout and "; 1 failed;" in run.stdout
    ):
        raise SystemExit(f"Expected only {failure} to fail\n{run.stdout}")
    print(f"Detected by {failure}")


with tempfile.TemporaryDirectory() as folder:
    work = Path(folder)
    (work / "src").mkdir()
    (work / "tests").mkdir()
    shutil.copyfile(root / "lean/input.toml", work / "Cargo.toml")
    shutil.copyfile(root / "lean/input.lock", work / "Cargo.lock")
    shutil.copyfile(root / "ci/intent.rs", work / "tests/intent.rs")

    test(work, original)
    # Move the boundary in both the implementation and its postcondition.
    test(work, changed("amount > 0", "amount > 1", 2), "one_unit_is_enough")
    cleared = changed("            false\n", "            self.reserved = 0;\n            false\n")
    test(work, cleared, "rejected_requests_preserve_the_slot")
    stale = changed("if accepted {", "if releasable {")
    test(work, stale, "replaying_an_old_cancel_keeps_the_new_reservation")

    restricted = changed(
        "pub fn try_reserve", "#[hax_lib::requires(amount != 1)]\n    pub fn try_reserve"
    )
    if assumptions(work, original) or assumptions(work, restricted) != ["Quota::try_reserve"]:
        raise SystemExit("Expected only the changed contract to exclude one unit")
    print("Detected the added precondition on Quota::try_reserve")
