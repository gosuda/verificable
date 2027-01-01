"""Read the six SETUP_TRIAL objects exported as JSON lines."""

from collections import defaultdict
import json
from pathlib import Path
import re
from statistics import mean
import sys

PHASES = ("rust", "proof_tools", "cli", "good", "warm", "miri")
HOSTS = {"x86_64-unknown-linux-gnu", "aarch64-unknown-linux-gnu", "aarch64-apple-darwin"}


def checked(rows):
    result = defaultdict(dict)
    for row in rows:
        host, trial = row["host"], row["trial"]
        if (row["schema"] != 1 or host not in HOSTS or type(trial) is not int or trial not in (1, 2)
                or trial in result[host]):
            raise ValueError("unexpected or duplicate trial")
        for size, names in ((40, ("rust", "nightly", "lean", "hax")), (64, ("manifest", "lock"))):
            if any(not re.fullmatch(f"[0-9a-f]{{{size}}}", row["pins"][key]) for key in names):
                raise ValueError("invalid tool or manifest revision")
        if (not re.fullmatch("[0-9a-f]{40}", row["revision"]) or not re.fullmatch("[0-9a-f]{64}", row["packet"])
                or set(row["phases"]) != set(PHASES)):
            raise ValueError("invalid commit, packet or stages")
        if any(row[key] != rows[0][key] for key in ("pins", "revision", "cli", "packet")):
            raise ValueError("different source or tool inputs")
        for phase in PHASES:
            item = row["phases"][phase]
            if any(type(item[k]) is not int or item[k] < 0
                   for k in ("ms", "received_bytes", "before_bytes", "after_bytes")):
                raise ValueError("invalid time, transfer or disk size")
        result[host][trial] = row["phases"]
    if set(result) != HOSTS or any(set(trials) != {1, 2} for trials in result.values()):
        raise ValueError("missing host or trial")
    return result


def summary(rows):
    for host, trials in sorted(checked(rows).items()):
        for stage in PHASES:
            pair = [trials[i][stage] for i in (1, 2)]
            yield dict(host=host, stage=stage, seconds=[r["ms"] / 1000 for r in pair],
                       mean_received_mib=round(mean(r["received_bytes"] for r in pair) / 2**20, 2),
                       mean_retained_mib=round(mean(r["after_bytes"] for r in pair) / 2**20, 2))


if __name__ == "__main__":
    for item in summary([json.loads(line) for line in Path(sys.argv[1]).read_text().splitlines()]):
        print(json.dumps(item))
