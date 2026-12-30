"""Check the installed candidate against the same contract twice."""
import json
import os
import subprocess


def check(method, arguments, expected):
    prior = None
    for i in range(2):
        flags = ["--fresh"] if not i and os.getenv("REGISTRY") == "true" else []
        command = ["cargo", "verificable", *arguments, *flags, "--json", "cases/refund_history.rs"]
        output = subprocess.run(command, stdout=subprocess.PIPE, check=False)
        if output.returncode != expected:
            raise SystemExit(f"{method} returned {output.returncode}")
        row = json.loads(output.stdout)
        stats = row.pop("incremental")
        if row["exit_code"] != expected or row["file_verified"] != (method == "lean"):
            raise SystemExit("unexpected verification status")
        if method == "lean":
            if row["replayed"] != 1 or [item["target"] for item in row["theorems"]] != ["refund"]:
                raise SystemExit("missing refund theorem")
            if stats["replayed_now"] != stats["executed"] or stats["reused_theorems"] != stats["reused"]:
                raise SystemExit("ambiguous kernel replay count")
        elif row["status"] != "tested" or row["verified"]:
            raise SystemExit("missing property test")
        if (stats["bypassed"] or stats["executed"] + stats["reused"] != 1
                or [u["method"] for u in stats["units"]] != [method]):
            raise SystemExit("unexpected incremental scope")
        if i and (stats["reused"] != 1 or row != prior):
            raise SystemExit("a matching success was lost or changed")
        if not i and os.getenv("REGISTRY") == "true" and stats["executed"] != 1:
            raise SystemExit("the installed registry check must run afresh")
        print(method, json.dumps(stats, sort_keys=True), flush=True)
        prior = row


if __name__ == "__main__":
    check("lean", ["--strict"], 0)
    check("pbt", ["test", "--pbt", "--function", "refund"], 6)
