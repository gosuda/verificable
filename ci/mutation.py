"""Report changed Rust paths and aggregate outcomes without exposing CLI output."""
from collections import Counter
import json
from pathlib import Path
import re
import subprocess
import sys


SCOPE = ("discovered", "selected", "attempted", "skipped")
OUTCOMES = ("caught", "missed", "unviable", "timeout", "unstable", "error", "not_run")
MAX_REPORT = 32 * 1024 * 1024
VERDICTS = {
    0: ("caught",),
    2: ("input_error",),
    3: ("tool_error",),
    7: ("missed",),
    8: ("incomplete", "empty", "unstable_baseline", "baseline_failed"),
    124: ("timeout",),
}
MESSAGES = {
    2: "The CLI rejected the input.",
    3: "A tool failed.",
    7: "At least one mutant survived the library tests.",
    8: "The sample is incomplete.",
    124: "The sample timed out.",
}


def git(*args):
    return subprocess.check_output(["git", *args], stderr=subprocess.DEVNULL, timeout=60)


def changes(base, head):
    if not all(re.fullmatch("[0-9a-f]{40}", sha) for sha in (base, head)):
        raise ValueError("expected full commit IDs")
    if git("rev-parse", "HEAD").strip() != head.encode():
        raise ValueError("expected the pull request head")
    # Use the merge base so later changes to main cannot enter the sample.
    options = ("diff", "--no-ext-diff", "--no-textconv", "--no-color", "--find-renames",
               f"{base}...{head}")
    stats = git(*options, "--numstat", "-z", "--", "*.rs")
    records = iter(stats.split(b"\0"))
    changed = []
    paths = []
    for record in records:
        if not record:
            break
        added, _, name = record.split(b"\t", 2)
        # A rename has two NUL-terminated paths. Keep both in the pathspec
        # so Git does not turn an edited rename into a whole new file.
        pair = [name] if name else [next(records), next(records)]
        path = pair[-1]
        changed.append(path)
        if (added not in (b"-", b"0") and path.startswith(b"src/")
                and not path.startswith(b"src/bin/")):
            paths.extend(pair)
    if not paths:
        return changed, b""
    patch = git("--literal-pathspecs", *options, "--unified=0", "--src-prefix=a/",
                "--dst-prefix=b/", "--ignore-blank-lines", "--ignore-space-at-eol",
                "--", *paths)
    # Diffstat can count whitespace even when only deletion hunks remain.
    if not re.search(rb"^@@ -\d+(?:,\d+)? \+\d+(?:,[1-9]\d*)? @@", patch, re.M):
        return changed, b""
    return changed, patch


def diff(base, head, output):
    changed, patch = changes(base, head)
    Path(output).write_bytes(patch)
    print("## Advisory mutation sample\n")
    print(f"**Changed Rust files ({len(changed)})**\n")
    # Never render Markdown, mentions or control characters from file names.
    names = [f"`{path.decode('ascii')}`" for path in changed
             if re.fullmatch(rb"[A-Za-z0-9_./ -]{1,150}\.rs", path)][:12]
    if names:
        print(", ".join(names) + "\n")
    omitted = len(changed) - len(names)
    if omitted:
        print(f"{omitted} file {'name' if omitted == 1 else 'names'} omitted.\n")
    print("The sample covers added or edited lines under `src/`, excluding `src/bin/`, "
          "blank lines and trailing spaces.\n")
    if patch:
        print("Cargo library tests run against at most five mutants.\n")
    else:
        print("No added library lines to sample. Zero mutants attempted. No coverage result.")


def counts(data, code):
    if (not isinstance(data, dict) or data.get("command") != "mutate"
            or data.get("schema") != "verificable.mutate.v1"
            or data.get("status") not in VERDICTS.get(code, ())):
        raise ValueError
    reported = data.get("exit_code")
    if type(reported) is not int or reported != code:
        raise ValueError
    values = data.get("summary")
    if not isinstance(values, dict) or not all(
            type(values.get(key)) is int and 0 <= values[key] <= sys.maxsize
            for key in SCOPE + OUTCOMES):
        raise ValueError
    rows = data.get("mutants")
    if not isinstance(rows, list) or not all(
            isinstance(row, dict) and isinstance(row.get("status"), str) for row in rows):
        raise ValueError
    statuses = Counter(row["status"] for row in rows)
    if (values["selected"] + values["skipped"] > values["discovered"]
            or not values["selected"] == len(rows) <= 5
            or values["attempted"] != len(rows) - values["not_run"]
            or set(statuses).difference(OUTCOMES)
            or any(statuses[key] != values[key] for key in OUTCOMES)
            or (values["attempted"] and (not isinstance(data.get("baseline"), dict)
                or data["baseline"].get("status") != "passed"))
            or (code == 7 and not values["missed"])
            or (code == 7 and (values["error"] or values["timeout"]))
            or (code == 0 and values["attempted"] and values["caught"] != len(rows))):
        raise ValueError
    return values


def activity(data, values):
    if "incremental" not in data:
        return None
    meta = data["incremental"]
    if (not isinstance(meta, dict) or type(meta.get("schema")) is not int
            or meta["schema"] != 1 or meta.get("mode") != "reuse"
            or meta.get("truncated") is not False or not isinstance(meta.get("units"), list)):
        raise ValueError
    units, rows = meta["units"], data["mutants"]
    if len(units) != len(rows):
        raise ValueError
    counts = Counter()
    seen = set()
    for unit, row in zip(units, rows):
        name = row.get("id")
        if (not isinstance(unit, dict) or unit.get("method") != "mutate"
                or not isinstance(name, str) or not re.fullmatch("[0-9a-f]{64}", name)
                or unit.get("name") != name or name in seen
                or unit.get("status") not in ("reused", "executed", "bypassed")
                or (unit["status"] == "reused" and row["status"] != "caught")):
            raise ValueError
        counts[unit["status"]] += 1
        seen.add(name)
    for key in ("reused", "executed", "bypassed"):
        if type(meta.get(key)) is not int or meta[key] != counts[key]:
            raise ValueError
    if (type(meta.get("stored")) is not int
            or not 0 <= meta["stored"] <= values["caught"] - counts["reused"]):
        raise ValueError
    return counts["reused"]


def report(code, result):
    message = MESSAGES.get(code, "Unexpected CLI exit.")
    try:
        with Path(result).open("rb") as stream:
            raw = stream.read(MAX_REPORT + 1)
            if len(raw) > MAX_REPORT:
                raise ValueError
        data = json.loads(raw)
        values = counts(data, code)
        reused = activity(data, values)
    except (OSError, ValueError, RecursionError):
        if code in (0, 7):
            message = "No reliable mutation result."
        print(f"{message} Counts unavailable or inconsistent.")
        return
    if not values["attempted"]:
        prefix = "" if code == 0 else message + " "
        message = prefix + "Zero mutants attempted. No coverage result."
    elif code == 0:
        message = "The library tests caught the attempted mutants in this sample."
    print(f"**{message}**\n")
    if reused is not None:
        print(f"Reused catches: {reused}. Fresh attempts: {values['attempted'] - reused}.\n")
    for keys in (SCOPE, OUTCOMES):
        print("| " + " | ".join(key.replace("_", " ").capitalize() for key in keys) + " |")
        print("|" + " ---: |" * len(keys))
        print("| " + " | ".join(str(values[key]) for key in keys) + " |\n")


if __name__ == "__main__":
    if len(sys.argv) == 5 and sys.argv[1] == "diff":
        try:
            diff(*sys.argv[2:])
        except (OSError, ValueError, StopIteration, subprocess.SubprocessError):
            sys.exit("Could not determine the changed library lines.")
    elif len(sys.argv) == 4 and sys.argv[1] == "report":
        report(int(sys.argv[2]), sys.argv[3])
    else:
        sys.exit("expected diff BASE HEAD PATCH or report EXIT_CODE JSON")
