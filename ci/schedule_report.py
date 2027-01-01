"""Check a schedule sweep offline and print one CSV row per configuration.

python3 -I ci/schedule_report.py [target/full.json] > target/schedule-cost.csv
Runs and detections include censored trials. Medians of search counters use
only valid trials. First confirmation time is conditional on a detection.
"""
import argparse
from collections import Counter, defaultdict
import csv
import gzip
import json
from pathlib import Path
import runpy
from statistics import median
import sys


ROOT = Path(__file__).resolve().parents[1]
ARCHIVE = ROOT / "benchmarks/schedules/linux-x86_64.json.gz"
runner = runpy.run_path(str(ROOT / "ci/schedules.py"))


def read(path):
    with (gzip.open if path.suffix == ".gz" else open)(path, "rb") as source:
        return json.load(source)


def check(data):
    """Check job identity and recompute the classification before grouping."""
    if (data["schema"] != "verificable.schedule-cost.v1" or data["suite"] not in ("full", "smoke")
            or data["shrinking"] != "not_run" or data["method"] != runner["METHOD"]):
        raise ValueError("unexpected schedule report")
    seeds = data["seeds"]
    if (not seeds or any(type(s) is not int or not 0 <= s < 2**32 for s in seeds)
            or len(seeds) != len(set(seeds))):
        raise ValueError("invalid or repeated seeds")
    jobs = list(runner["jobs"](data["suite"] == "full", seeds))
    rows = data["rows"]
    if len(jobs) != len(rows):
        raise ValueError("incomplete schedule sweep")
    systematic = {}
    for job, row in zip(jobs, rows):
        key = tuple(sorted((k, json.dumps(v, sort_keys=True)) for k, v in job.items() if k != "policy"))
        if (job != row["job"] or row["exact_paths"] != runner["exact_paths"](job)
                or type(row["wall_ns"]) is not int or row["wall_ns"] <= 0):
            raise ValueError("invalid job or timing")
        if row["timed_out"] or row["exit_code"]:
            expected = "timed_out" if row["timed_out"] else "error"
            if row["status"] != expected or row["detected"] is not False or "metrics" in row:
                raise ValueError("interrupted job counted as evidence")
            continue
        m = row["metrics"]
        status = runner["validate"](job, row)
        if (status not in runner["VALID"] or row["status"] != status
                or row["detected"] is not bool(m["replayed"]) or row["peak_rss_kib"] <= 0
                or m["exploration_ns"] + m["replay_ns"] > row["wall_ns"]):
            raise ValueError("inconsistent measurement or replay")
        for name in ("completed", "distinct"):
            if row[name + "_per_second"] != m[name] * (1e9 / m["exploration_ns"]):
                raise ValueError("unexpected throughput")
        if status == "exhaustive" and job["policy"] == "systematic":
            systematic[key] = m["observations"]
        paired = status == "classes_exhaustive" and key in systematic
        if (paired != ("matches_systematic" in row)
                or paired and (row["matches_systematic"] is not True or systematic[key] != m["observations"])):
            raise ValueError("incorrect reduction comparison")
    if data["summary"] != runner["summary"](rows):
        raise ValueError("summary differs from the trials")


def aggregate(rows):
    groups = defaultdict(list)
    for r in rows:
        job = r["job"]
        w = job["workload"]
        groups[w["kind"], w.get("workers", 3), w.get("events"), w.get("keys"),
               job["broken"], job["first_of"], job["paths"] + job["samples"], job["policy"]].append(r)
    for key, trials in groups.items():
        valid = [r for r in trials if r["status"] in runner["VALID"]]
        metrics = [r["metrics"] for r in valid]
        counts = Counter(r["status"] for r in trials)
        first = [m["first"]["confirmed_ns"] for m in metrics if m["first"] is not None]
        yield (*key, len(trials), len(valid), len(first), counts["timed_out"], counts["error"],
               counts["interrupted"], counts["exhaustive"], counts["classes_exhaustive"],
               counts["bounded"], counts["sampled"], median(r["wall_ns"] for r in trials),
               max((r["peak_rss_kib"] or 0 for r in trials), default=0) or None,
               *(median(m[k] for m in metrics) if metrics else None for k in COUNTERS),
               median(first) if first else None, sum(m["replayed"] for m in metrics))


COUNTERS = ("attempted", "completed", "distinct", "revisits", "pruned", "steps", "exploration_ns", "replay_ns")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("report", type=Path, default=ARCHIVE, nargs="?")
    data = read(parser.parse_args().report)
    check(data)
    rows = data["rows"]
    print(f"{len(rows)} trials, {sum(r['detected'] for r in rows)} with a detection,"
          f" {sum('matches_systematic' in r for r in rows)} exhaustive pairs,"
          f" {sum(r.get('metrics', {}).get('replayed', 0) for r in rows)} confirmed replays",
          file=sys.stderr)
    writer = csv.writer(sys.stdout, lineterminator="\n")
    writer.writerow(("kind", "workers", "events", "keys", "broken", "first_of", "budget", "policy",
                     "runs", "valid", "detected", "timed_out", "error", "interrupted", "exhaustive",
                     "classes_exhaustive", "bounded", "sampled", "median_wall_ns", "max_rss_kib",
                     *("median_" + k for k in COUNTERS), "median_first_confirmed_ns", "total_replays"))
    writer.writerows(aggregate(rows))


if __name__ == "__main__":
    main()
