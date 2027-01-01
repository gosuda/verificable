"""Validate the recorded Lean evidence and recompute the paired comparison."""
import argparse
import gzip
import json
from pathlib import Path
from statistics import median

from arms import CASES, GROUPS, HERE, ROUNDS
from evidence import validate

RAW = HERE / "raw.jsonl.gz"


def read(path):
    with gzip.open(path, "rt", encoding="utf-8") as stream:
        return [json.loads(line) for line in stream]


def pairs(trials, cases):
    lookup = {(r["case"], r["round"], r["arm"]): r for r in trials}
    for i in range(1, ROUNDS + 1):
        for case in cases:
            yield lookup[case, i, "identity"], lookup[case, i, "adaptive"]


def paired_rows(trials):
    yield ("split", "goal", "round", "hint", "first_run", "identity_first", "adaptive_first",
           "identity_kernel", "adaptive_kernel", "identity_attempts", "adaptive_attempts",
           "delta_attempts", "identity_hb", "adaptive_hb", "delta_hb",
           "identity_ns", "adaptive_ns", "delta_ns")
    first_run = {}
    for trial in trials:
        first_run.setdefault((trial["round"], trial["case"]), trial["arm"])
    for a, b in pairs(trials, CASES):
        first = first_run[a["round"], a["case"]]
        for x, y in zip(a["goals"], b["goals"], strict=True):
            yield (a["split"], x["id"], a["round"], int(x["feature"]), first,
                   x["first_success"] or x["status"], y["first_success"] or y["status"],
                   a["kernel"], b["kernel"], len(x["attempts"]), len(y["attempts"]),
                   len(y["attempts"]) - len(x["attempts"]), x["heartbeats"], y["heartbeats"],
                   y["heartbeats"] - x["heartbeats"], x["ns"], y["ns"], y["ns"] - x["ns"])


def paired_tsv(trials):
    return "".join("\t".join(map(str, row)) + "\n" for row in paired_rows(trials))


def trace(trials, key):
    rows = [(t, g) for t in trials for g in t["goals"] if g["id"] == key]
    if not rows:
        raise ValueError(f"unknown goal {key!r}")
    goal = rows[0][1]
    lines = [key, goal["normalized"], "",
             f"Raw heartbeat limits per goal {goal['total']} and per declaration {goal['declaration']}",
             "Attempts appear in execution order. The first closure ends a search.",
             "  Run  Arm        Hint    First success       Kernel     Theorem",
             "       #  Tactic                 Outcome       Limit      Raw hb   Elapsed ns"]
    for trial, goal in rows:
        run = trial["round"] or "base"
        hint = {None: "-", True: "yes", False: "no"}[goal["feature"]]
        lines.append(f"  {run:>4} {trial['arm']:<10} {hint:<7} {goal['first_success'] or '-':<19}"
                     f" {trial['kernel']:<10} {trial['status']}")
        for i, attempt in enumerate(goal["attempts"], 1):
            lines.append(f"      {i:>2}  {attempt['attempt']:<22} {attempt['status']:<8}"
                         f" {attempt['limit']:>10} {attempt['heartbeats']:>11} {attempt['ns']:>12}")
    return "\n".join(lines)


def outcomes(label, observations, success):
    flags = [(x["status"] == success, y["status"] == success) for x, y in observations]
    counts = [flags.count(pair) for pair in ((True, True), (False, False), (False, True), (True, False))]
    return (f"  {label:<13} both {counts[0]}, neither {counts[1]}, "
            f"adaptive only {counts[2]}, identity only {counts[3]}")


def costs(label, observations, measure):
    entries = [(measure(x), measure(y)) for x, y in observations]
    deltas = [y - x for x, y in entries]
    lower = sum(d < 0 for d in deltas)
    same = deltas.count(0)
    higher = len(entries) - lower - same
    return (f"  {label:<14} {sum(x for x, _ in entries):>13} {sum(y for _, y in entries):>13} "
            f"{sum(deltas):>+13} {lower:>7} {same:>6} {higher:>7}")


def round_deltas(runs, field):
    totals = [0] * ROUNDS
    for x, y in runs:
        for a, b in zip(x["goals"], y["goals"], strict=True):
            totals[x["round"] - 1] += b[field] - a[field]
    return ", ".join(f"{n:+d}" for n in totals)


def summary(records, trials):
    host = " ".join(records[0]["platform"])
    lines = [f"{ROUNDS} paired rounds per case on {host}. Deltas are adaptive minus identity.",
             "Sums include failed attempts. Cost comparisons count goal pairs,",
             "except proof ns, which counts theorem pairs and includes Lean startup.",
             "A closed goal can belong to a theorem that did not replay.",
             "", "Separate setup times in seconds with prepared dependencies"]
    for row in records[1:4]:
        lines.append(f"  Fresh CLI {row['split']:<14} {row['ns'] / 1e9:8.3f}  {row['cli']['status']}")
    for name, row in records[4]["builds"].items():
        lines.append(f"  Build {name:<18} {row['ns'] / 1e9:8.3f}")

    for split, cases in GROUPS.items():
        runs = list(pairs(trials, cases))
        goals = [p for x, y in runs for p in zip(x["goals"], y["goals"], strict=True)]
        changed = [(x, y) for x, y in goals if x["feature"]]
        lines += ["", f"{split}  {len(cases)} cases, {sum(cases.values())} goals per arm per round",
                  outcomes("Replayed", runs, "verified"), outcomes("Closed", goals, "closed"),
                  "                      Identity      Adaptive         Delta   Lower    Tie  Higher",
                  costs("Attempts", goals, lambda g: len(g["attempts"])),
                  costs("Raw heartbeats", goals, lambda g: g["heartbeats"]),
                  costs("Attempt ns", goals, lambda g: g["ns"]),
                  costs("Proof ns", runs, lambda r: r["proof_ns"]),
                  "  Raw heartbeat deltas by round  " + round_deltas(runs, "heartbeats"),
                  "  Attempt ns deltas by round     " + round_deltas(runs, "ns")]
        replayed = [(x, y) for a, b in runs if a["kernel"] == b["kernel"] == "replayed"
                    for x, y in zip(a["goals"], b["goals"], strict=True)]
        if replayed and len(replayed) != len(goals):
            lines += ["  Goals in theorem pairs that both replayed",
                      costs("Attempts", replayed, lambda g: len(g["attempts"])),
                      costs("Raw heartbeats", replayed, lambda g: g["heartbeats"]),
                      costs("Attempt ns", replayed, lambda g: g["ns"])]
        if changed:
            lines += ["  When the order changed",
                      costs("Attempts", changed, lambda g: len(g["attempts"])),
                      costs("Raw heartbeats", changed, lambda g: g["heartbeats"]),
                      costs("Attempt ns", changed, lambda g: g["ns"])]
            lines.append("  First success (attempt number), identity to adaptive")
            for key in dict.fromkeys(x["id"] for x, _ in changed):
                group = [(x, y) for x, y in changed if x["id"] == key]
                delta = [y["heartbeats"] - x["heartbeats"] for x, y in group]
                time = [y["ns"] - x["ns"] for x, y in group]
                wins = {f"{x['first_success'] or x['status']} ({len(x['attempts'])}) to "
                        f"{y['first_success'] or y['status']} ({len(y['attempts'])})" for x, y in group}
                lines.append(f"    {key}  {', '.join(sorted(wins))}, median deltas "
                             f"{median(delta):+.1f} raw hb, {median(time) / 1e6:+.2f} ms")

    lines += ["", "Paired sums per case. I is identity and A is adaptive.",
              "  Case                 Replays    Closed     Delta     Delta       Delta",
              "                       I   A     I     A  attempts    raw hb  attempt ns"]
    for case in CASES:
        runs = list(pairs(trials, [case]))
        left, right = zip(*runs)
        verified = [sum(t["kernel"] == "replayed" for t in arm) for arm in (left, right)]
        goals = [[g for t in arm for g in t["goals"]] for arm in (left, right)]
        closed = [sum(g["status"] == "closed" for g in arm) for arm in goals]
        attempts = [sum(len(g["attempts"]) for g in arm) for arm in goals]
        hb = [sum(g["heartbeats"] for g in arm) for arm in goals]
        ns = [sum(g["ns"] for g in arm) for arm in goals]
        lines.append(f"  {case:<19} {verified[0]:>2} {verified[1]:>3} {closed[0]:>5} {closed[1]:>5}"
                     f" {attempts[1] - attempts[0]:>+9} {hb[1] - hb[0]:>+10} {ns[1] - ns[0]:>+12}")

    lines += ["", "Separate upstream without SMT, one run per case",
              "  Case               Closed    Attempts      Raw hb    Attempt ns   Replay"]
    for row in trials:
        if row["arm"] != "upstream":
            continue
        goals = row["goals"]
        closed = sum(g["status"] == "closed" for g in goals)
        lines.append(f"  {row['case']:<18} {closed:>2}/{len(goals):<2} {sum(len(g['attempts']) for g in goals):>10}"
                     f" {sum(g['heartbeats'] for g in goals):>11} {sum(g['ns'] for g in goals):>13}"
                     f"   {row['kernel']} ({row['status']})")
    lines += ["", "Rejected two replayed controls outside the pairs.",
              "  One omitted simp_grind. One reduced the generic attempt limit."]
    return "\n".join(lines) + "\n"


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--raw", type=Path, default=RAW)
    output = parser.add_mutually_exclusive_group()
    output.add_argument("--pairs", action="store_true", help="emit one TSV row per goal pair")
    output.add_argument("--goals", action="store_true", help="emit per-goal JSON with every attempt")
    output.add_argument("--trace", metavar="CASE/N", help="display the attempts for one goal")
    args = parser.parse_args()
    records = read(args.raw)
    trials = validate(records)
    if args.trace is not None:
        try:
            print(trace(trials, args.trace))
        except ValueError as exc:
            parser.error(str(exc))
    elif args.goals:
        for row in trials:
            metadata = {name: value for name, value in row.items() if name != "goals"}
            for goal in row["goals"]:
                print(json.dumps({**metadata, **goal, "theorem_status": row["status"]}, ensure_ascii=False))
    else:
        print(paired_tsv(trials) if args.pairs else summary(records, trials), end="")


if __name__ == "__main__":
    try:
        main()
    except (ValueError, KeyError, TypeError, OSError, EOFError) as exc:
        raise SystemExit(f"Invalid comparison evidence ({exc})") from exc
