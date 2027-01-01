"""Compare controlled schedules on Linux (Python 3.9+, GNU time and prlimit).

python3 -I ci/schedules.py --smoke --output target/smoke.json
python3 -I ci/schedules.py --full --seconds 15 --memory-mib 256 --output target/full.json

Cache Cargo dependencies first. Build once, then cap each fresh process,
including its replays. Timeouts and invalid results stay in the denominator.
"""
import argparse
from collections import Counter, defaultdict
import hashlib
import json
import math
import os
from pathlib import Path
import platform
import signal
import subprocess
import sys
import time


ROOT = Path(__file__).resolve().parents[1]
POLICIES = ("mixed", "systematic", "seeded", "dpor", "context", "coverage")
VALID = {"exhaustive", "sampled", "bounded", "classes_exhaustive", "interrupted"}
VIOLATION = dict(counter="lost_update", first="last_worker_first", retry="double_charge", cancel="blocked")
BUILD = ["cargo", "build", "--quiet", "--locked", "--offline", "--release", "--example",
         "schedule_cost", "--message-format=json-render-diagnostics"]
METHOD = {
    "scope": "finite deterministic workers, fixed faults, no OS or real Tokio scheduling",
    "budget": "paths + samples per job, steps per path, first_of selects only the first Cases plan",
    "process": "Linux prlimit RLIMIT_AS, GNU time %M peak RSS, wall limit includes startup and replay",
    "timing": "exploration includes instrumentation and excludes replay, rates use exploration time",
    "completed": "complete or failed, excludes blocked and step-limited prefixes",
    "distinct": "exact worker-ID traces from one fixed input, including interrupted attempts",
    "steps": "search step calls, trace_steps sums visited trace lengths",
    "observations": "terminal verdict and values, no state merging",
    "replay": "every violation and deadlock, full decisions and per-worker logs, reduction disabled",
    "systematic": "ordinary depth-first scheduler without samples",
    "mixed": "DFS then two round robins and seeded draws if work remains",
    "seeded": "schedule::run with seed XOR (zero-based path index << 32)",
    "dpor": "sleep sets, declared read/write independence, unknown effects disable pruning",
    "context": "total switches <= worker count, including forced changes",
    "coverage": "least visited worker at the current program counters, rotating ties",
    "counter": "read events-1 times, then increment worker % keys. A stale store can lose increments",
    "first": "three events each. The defect rejects the highest ID first. Values are one-based",
    "retry": "lose reply 0 at tick 0, retry at tick 1 tied with new arrivals. Bad cache holds one ID",
    "cancel": "reply 0 or cancellation 1 must wake waiter 2. A lost wakeup can deadlock",
}


def counter(workers, events, keys):
    return dict(kind="counter", workers=workers, events=events, keys=keys)


def jobs(full, seeds):
    # Change one factor at a time around four workers, three events, one key.
    cases = [counter(2, 2, 1), counter(2, 3, 1), counter(3, 3, 3), counter(3, 3, 2),
             counter(4, 3, 1), dict(kind="first", workers=3),
             dict(kind="retry", workers=3), dict(kind="cancel")]
    if full:
        cases += [counter(3, 3, 1), counter(6, 3, 1), counter(4, 2, 1), counter(4, 4, 1),
                  counter(4, 3, 2), counter(4, 3, 4), dict(kind="first", workers=6),
                  dict(kind="retry", workers=8)]

    def group(work, total=4224, mixed=128, first_of=None, census=False):
        for seed in seeds[:1] if census else seeds:
            for broken in (False, True):
                for policy in ("systematic", "dpor") if census else POLICIES:
                    samples = {"mixed": mixed, "seeded": total}.get(policy, 0)
                    yield dict(workload=work, policy=policy, broken=broken, seed=seed,
                               paths=total - samples, samples=samples, steps=256, first_of=first_of)

    for work in cases:
        yield from group(work)
    for n, total in [(38, 67), (39, 65), (40, 64)]:
        yield from group(dict(kind="first", workers=3), total, 13, n)
    if full:
        for keys in (1, 4):
            yield from group(counter(4, 3, keys), 369600, census=True)


def exact_paths(job):
    work = job["workload"]
    if work["kind"] not in ("counter", "first"):
        return None
    w, e = work["workers"], work.get("events", 3)
    total = math.factorial(w * e) // math.factorial(e) ** w
    if work["kind"] == "first" and job["broken"]:
        return total - total // w + 1  # All last-first continuations stop at step one.
    return total


def build():
    start = time.monotonic_ns()
    messages = subprocess.check_output(BUILD, cwd=ROOT)
    elapsed = time.monotonic_ns() - start
    binary, = (Path(msg["executable"]) for msg in map(json.loads, messages.splitlines())
               if msg.get("executable") and msg["target"]["name"] == "schedule_cost")
    return binary, dict(command=BUILD, wall_ns=elapsed,
                        sha256=hashlib.sha256(binary.read_bytes()).hexdigest())


def environment():
    cpu = Path("/proc/cpuinfo").read_text().splitlines()

    def version(*args):
        return subprocess.check_output(args, text=True, cwd=ROOT).strip()

    return dict(kernel=platform.release(), machine=platform.machine(),
                cpu=next((s.split(":", 1)[1].strip() for s in cpu if s.startswith("model name")), None),
                available_cpus=len(os.sched_getaffinity(0)), python=platform.python_version(),
                cargo=version("cargo", "-V"), rustc=version("rustc", "-Vv"),
                prlimit=version("prlimit", "--version"),
                time=version("/usr/bin/time", "--version").splitlines()[0])


def child(command, seconds, memory_mib):
    # Direct wait4 can include Python's resident heap at exec. GNU time
    # starts the measured child from its own small, fresh process image.
    args = ["prlimit", f"--as={memory_mib << 20}", "--core=0", "--fsize=65536",
            "--", "/usr/bin/time", "-q", "-f", "rss=%M", "--", *command]
    with os.fdopen(os.memfd_create("schedule-output"), "w+b") as out:
        start = time.monotonic_ns()
        timed_out = False
        with subprocess.Popen(args, start_new_session=True, stdout=out, stderr=subprocess.PIPE) as proc:
            try:
                remaining = seconds - (time.monotonic_ns() - start) / 1e9
                _, report = proc.communicate(timeout=max(0, remaining))
            except subprocess.TimeoutExpired:
                timed_out = True
                # GNU time ignores SIGINT while waiting and can still report RSS.
                os.killpg(proc.pid, signal.SIGINT)
                try:
                    _, report = proc.communicate(timeout=.1)
                except subprocess.TimeoutExpired:
                    os.killpg(proc.pid, signal.SIGKILL)
                    _, report = proc.communicate()
        error, _, rss = report.rstrip().rpartition(b"rss=")
        peak = int(rss) if rss.isdigit() else None
        timing = dict(wall_ns=time.monotonic_ns() - start, peak_rss_kib=peak,
                      exit_code=proc.returncode, timed_out=timed_out)
        out.seek(0)
        return timing, (error or report) if proc.returncode else out.read(65536)


def check_witness(job, m):
    """Independently check the recorded first failure in the four fixed models."""
    f, work = m["first"], job["workload"]
    kind = work["kind"]
    n = work.get("workers", 3)
    path = f["path"]
    trace = f["decisions"]
    if (not 1 <= path <= m["attempted"] or not 0 < len(trace) <= job["steps"]
            or f["outcome"] != VIOLATION[kind] or [f["outcome"], f["values"]] not in m["observations"]
            or not 0 <= f["discovery_ns"] <= m["exploration_ns"]
            or not f["discovery_ns"] <= f["confirmed_ns"] <= m["exploration_ns"] + m["replay_ns"]):
        raise ValueError("invalid replay witness")
    if job["policy"] == "seeded" and f["path_seed"] != job["seed"] ^ ((path - 1) << 32):
        raise ValueError("wrong replay seed")

    # Failed traces terminate at the first rejected worker, the second
    # nonconsecutive charge, a lost wakeup, or the final counter check.
    log = [[] for _ in range(n)]
    values = [0] * work.get("keys", n if kind == "retry" else 1)
    remaining = [work.get("events", 3)] * n
    if kind == "retry":
        remaining = [2] + [1] * (n - 1)
    if kind == "cancel":
        remaining = [1, 1, 1]
    violated = False
    for step, (ready, worker) in enumerate(trace):
        candidates = [i for i, left in enumerate(remaining) if left]
        if kind == "retry" and step == 0:
            candidates = [0]
        if kind == "cancel" and not values[0]:
            candidates = [i for i in candidates if i != 2]
        if (violated or ready != candidates or type(worker) is not int or worker not in candidates
                or any(type(i) is not int for i in ready)):
            raise ValueError("decision disagrees with enabled workers")
        remaining[worker] -= 1
        if kind == "first":
            values[0] = values[0] or worker + 1
            violated = values[0] == n
            observed = values[0]
        elif kind == "retry":
            # A repeated charge requires another arrival between both deliveries of 0.
            if worker != 0 or step != 1:
                values[worker] += 1
            violated = values[worker] == 2
            observed = values[worker]
        elif kind == "cancel":
            # Only cancellation followed by the late reply leaves waiter 2 blocked.
            if step == 0 and worker == 0:
                values[0] = 1
            violated = not values[0] and step == 1
            observed = values[0]
        else:
            key = worker % len(values)
            if not remaining[worker]:
                values[key] = log[worker][-1] + 1
            violated = not any(remaining) and sum(values) < n
            observed = values[key]
        log[worker].append(observed)
    if not violated or log != f["observations"] or values != f["values"]:
        raise ValueError("observations do not reproduce the failure")


def check_totals(work, m):
    kind, n = work["kind"], work.get("workers", 3)
    failures, complete = m["failures"], m["completed"] - m["failures"]
    blocked = m["blocked"]
    outcomes = Counter(name for name, _ in m["observations"])
    expected = {name for name, count in [
        ("complete", complete), (VIOLATION[kind], failures), ("blocked", blocked)
    ] if count}
    if (set(outcomes) != expected or (kind != "cancel" and blocked)
            or (kind == "cancel" and failures) or outcomes["complete"] > complete
            or outcomes[VIOLATION[kind]] > failures + blocked):
        raise ValueError("outcomes disagree with completion and failure counts")
    if m["step_limited"]:
        return
    length = {"counter": n * work.get("events", 0), "first": 3 * n,
              "retry": n + 1, "cancel": 3}[kind]
    shortest = {"first": 1, "retry": 3}.get(kind, length)
    longest = 1 if kind == "first" else length
    known = complete * length + 2 * blocked
    if not known + failures * shortest <= m["trace_steps"] <= known + failures * longest:
        raise ValueError("impossible path lengths")


def validate(job, data):
    m = data["metrics"]
    counts = ("attempted", "completed", "distinct", "revisits", "seeded", "samples", "steps",
              "trace_steps", "failures", "blocked", "step_limited", "replayed",
              "replay_mismatches", "pruned", "context_cutoffs", "exploration_ns", "replay_ns")
    if data["job"] != job or any(type(m[k]) is not int or m[k] < 0 for k in counts):
        raise ValueError("wrong job or counters")
    attempted, completed = m["attempted"], m["completed"]
    if (not 0 < attempted <= job["paths"] + job["samples"]
            or attempted != completed + m["blocked"] + m["step_limited"]
            or not 0 < m["distinct"] == attempted - m["revisits"]
            or not attempted <= m["trace_steps"] <= attempted * job["steps"]
            or m["failures"] > completed or m["samples"] > min(job["samples"], completed)
            or m["seeded"] > attempted or not m["steps"] or not m["exploration_ns"]
            or m["shrink_ns"] is not None):
        raise ValueError("inconsistent path or step counts")
    if (m["replayed"] + m["replay_mismatches"] != m["failures"] + m["blocked"]
            or bool(m["replayed"]) != (m["first"] is not None)):
        raise ValueError("inconsistent replay counts")
    if m["replay_mismatches"]:
        return "replay_mismatch"
    work = job["workload"]
    disjoint = work["kind"] == "counter" and work["keys"] == work["workers"]
    can_fail = job["broken"] and not disjoint
    if not can_fail and m["replayed"]:
        return "control_failure"
    check_totals(work, m)
    if m["replayed"]:
        check_witness(job, m)
    status = m["status"]
    policy = job["policy"]
    if m["step_limited"] or (m["blocked"] and policy != "dpor"):
        expected = "interrupted"
    elif policy == "dpor":
        expected = "bounded" if m["truncated"] else "classes_exhaustive"
    elif policy in ("coverage", "context"):
        expected = "bounded"
    elif policy == "seeded" or m["samples"]:
        expected = "sampled"
    else:
        expected = "bounded" if m["truncated"] else "exhaustive"
    if (status != expected or (policy == "seeded" and m["seeded"] != attempted)
            or (status == "sampled" and m["samples"] != job["samples"])
            or (status in ("sampled", "bounded") and policy != "context"
                and attempted != job["paths"] + job["samples"])):
        raise ValueError("inconsistent search mode")
    exact = exact_paths(job)
    if exact:
        if status == "exhaustive" and not attempted == m["distinct"] == exact:
            raise ValueError("wrong exact path count")
        if (exact <= job["paths"] and policy in ("mixed", "systematic")
                and status not in ("exhaustive", "interrupted")):
            raise ValueError("missed exhaustive search")
    if can_fail and not m["replayed"] and (status in ("exhaustive", "classes_exhaustive")
            or (job["first_of"] and job["policy"] == "mixed")):
        return "missed_expected"
    return status


def execute(binary, job, seconds, memory_mib):
    timing, raw = child([str(binary), json.dumps(job)], seconds, memory_mib)
    row = dict(job=job, exact_paths=exact_paths(job), detected=False, **timing)
    if timing["timed_out"]:
        return dict(row, status="timed_out")
    if timing["exit_code"]:
        return dict(row, status="error", diagnostic=raw[:256].decode(errors="replace"))
    if not timing["peak_rss_kib"]:
        return dict(row, status="invalid", diagnostic="missing peak RSS")
    try:
        data = json.loads(raw)
        status = validate(job, data)
    except (KeyError, ValueError, TypeError, RecursionError) as e:
        return dict(row, status="invalid", diagnostic=str(e)[:256])
    m = data["metrics"]
    rate = 1e9 / m["exploration_ns"]
    return dict(row, status=status, metrics=m, detected=status in VALID and bool(m["replayed"]),
                completed_per_second=m["completed"] * rate, distinct_per_second=m["distinct"] * rate)


def summary(rows):
    groups = defaultdict(list)
    for row in rows:
        key = {k: v for k, v in row["job"].items() if k != "seed"}
        groups[json.dumps(key, sort_keys=True)].append(row)
    return [dict(job=json.loads(key), runs=len(group), detected=sum(r["detected"] for r in group),
                 no_failure=sum(r["status"] in VALID and not r["detected"] for r in group),
                 statuses=Counter(r["status"] for r in group)) for key, group in groups.items()]


def compare(rows):
    # Only an exhaustive reference can establish equality of terminal sets.
    def key(row):
        return json.dumps({k: v for k, v in row["job"].items() if k != "policy"}, sort_keys=True)

    reference = {key(r): r["metrics"]["observations"] for r in rows
                 if r["status"] == "exhaustive" and r["job"]["policy"] == "systematic"}
    for row in rows:
        if row["status"] == "classes_exhaustive" and key(row) in reference:
            row["matches_systematic"] = row["metrics"]["observations"] == reference[key(row)]
            if not row["matches_systematic"]:
                row.update(status="observation_mismatch", detected=False)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--smoke", action="store_true", help="default")
    mode.add_argument("--full", action="store_true")
    parser.add_argument("--seconds", type=float, default=15)
    parser.add_argument("--memory-mib", type=int, default=256, help="per-process address space")
    parser.add_argument("--seeds", nargs="+", type=int)
    parser.add_argument("--output", type=Path, default=Path("target/schedules.json"))
    args = parser.parse_args()
    seeds = args.seeds or ([0, 1, 7, 42, 2026] if args.full else [0])
    if (not math.isfinite(args.seconds) or args.seconds <= 0 or args.memory_mib <= 0
            or len(set(seeds)) != len(seeds) or not all(0 <= s < 2**32 for s in seeds)):
        parser.error("expected positive limits and distinct 32-bit seeds")
    if not sys.platform.startswith("linux") or not os.access("/usr/bin/time", os.X_OK):
        parser.error("requires Linux with GNU time at /usr/bin/time")
    binary, compilation = build()
    limits = dict(seconds=args.seconds, memory_mib=args.memory_mib)
    rows = [execute(binary, job, **limits) for job in jobs(args.full, seeds)]
    compare(rows)
    result = dict(schema="verificable.schedule-cost.v1", suite="full" if args.full else "smoke",
                  environment=environment(), build=compilation, seeds=seeds, limits=limits,
                  method=METHOD, shrinking="not_run", rows=rows, summary=summary(rows))
    args.output.parent.mkdir(parents=True, exist_ok=True)
    args.output.write_text(json.dumps(result, separators=(",", ":")) + "\n")
    print(f"{len(rows)} runs in {args.output} {dict(Counter(r['status'] for r in rows))}")
    # The cancellation mutant intentionally interrupts ordinary exploration
    # with a replayed deadlock. No built-in job should reach the step bound.
    return int(not rows or any(r["status"] not in VALID or r["metrics"]["step_limited"] for r in rows))


if __name__ == "__main__":
    sys.exit(main())
