"""Build an edited, output-only asciicast from fresh refund checks."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
SELLER = ROOT / "demo/seller-balance"
CARGO = ("cargo", "run", "--locked", "--quiet")
CLI = (*CARGO, "--bin", "cargo-verificable", "--")
DST = (*CARGO, "--example", "lean_schedule")
WIDTH, HEIGHT, SECONDS, SUMMARY_AT = 56, 13, 24, 18


def check(ok, reason):
    if not ok:
        raise SystemExit(reason)


def run(*args, expect=0):
    result = subprocess.run(args, cwd=ROOT, stdout=subprocess.PIPE, encoding="utf-8",
                            env=dict(os.environ, VERIFICABLE_INCREMENTAL="off"))
    check(result.returncode == expect, f"{args[0]} exited {result.returncode}, expected {expect}")
    return result.stdout


def rust_checks(work):
    policy = SELLER / "policy.rs"
    report = json.loads(run(*CLI, "--json", policy))
    theorem, = report["theorems"]
    check(report["verified"] and report["file_verified"] and report["replayed"] == 1
          and type(theorem["goals"]) is int and theorem["goals"] == len(report["rungs"])
          and theorem["name"] == "subject.next_balance.spec.proof"
          and theorem["mode"] == "contracts" and theorem["precondition"]["status"] == "absent",
          "Missing unrestricted next_balance proof")

    # Use the same self-contained file as demo/seller-balance/reproduce.sh.
    source = work / "seller.rs"
    source.write_bytes(policy.read_bytes() + (SELLER / "balance.rs").read_bytes())
    calls = {}
    for name in ("locked", "cas"):
        result = json.loads(run(*CLI, "test", "--json", "--function", name, source, expect=6))
        target, = result["targets"]
        method, = target["methods"]
        check(result["exit_code"] == 6 and result["seed"] == 0
              and target["name"] == name and target["property"] == "contracts"
              and target["status"] == "tested" and method["name"] == "pbt"
              and method["status"] == "passed" and method["inputs"] == 1000
              and not method["filtered"] and not method["unchecked"], f"Missing {name} inputs")
        calls[name] = method["inputs"]

    native = run("bash", "demo/seller-balance/reproduce.sh", "--rust")
    runs = {name: tuple(map(int, fields)) for name, *fields in re.findall(
        r"^(Mutex|CAS|Broken load/store) accepted (\d+)/(\d+) refunds of (\d+), balance (\d+)$",
        native, re.MULTILINE)}
    check("5 passed; 0 failed" in native and len(runs) == 3, "Missing Rust thread results")
    return theorem["goals"], calls, runs


def simulation(work, runs):
    checks = run("bash", "examples/lean_schedule/check.sh")
    check("'Refund.conservation' depends on axioms" in checks and "replaying Proofs" in checks
          and "Negative control passed." in checks, "Missing model proof or negative control")
    output = run(*DST)
    record = work / "first.json"
    saved = run(*DST, "--", "record", record)
    replay = run(*DST, "--", "replay", record)
    start, amount, other = map(int, re.match(
        r"Seller balance (\d+) KRW +Refunds A=(\d+) B=(\d+)", output).groups())
    check((start, amount, other) == (10000, 7000, 7000), "Unexpected refund requests")

    lines = output.splitlines()
    stats = {}
    for method, name in (("split", "Broken load/store"), ("cas", "CAS"), ("mutex", "Mutex")):
        rows = [s for s in lines if s.startswith(method + "  ")]
        failures = [s for s in rows if s.endswith("FAIL")]
        n, bad = len(rows), len(failures)
        check(n and f"{method} paths={n} failures={bad} Rust + Lean replays={n}" in lines,
              f"Unconfirmed {method} replay count")
        for row in rows:
            who, total, left, _, verdict = row.split()[-5:]
            count = 2 if who == "A+B" else 1
            check(who in ("A", "B", "A+B") and verdict in ("ok", "FAIL")
                  and int(left) == start - amount and int(total) == count * amount
                  and (verdict == "FAIL") == (count == 2), f"Unexpected {method} outcome")
        check(runs[name] == (2 if bad else 1, 2, amount, start - amount),
              f"Rust thread result differs for {name}")
        stats[method] = (bad, n, sum(int(row.split()[-2]) for row in rows))
        if method == "split":
            check(bad and failures[0] in saved and failures[0] in replay, "First failure changed")

    _, (decisions, snapshots, failed) = json.loads(record.read_text())
    steps = [choice for _, choice in decisions]
    check(failed and steps == ["A.load", "B.load", "A.store", "B.store"]
          and len(snapshots) == len(steps) + 1, "Unexpected split trace")
    def buyer(b):
        return [b["pc"], "/", json.dumps(b["read"]), "/", json.dumps(b["approved"])]

    trace = []
    printed = replay.splitlines()[-len(snapshots):]
    check(len(printed) == len(snapshots), "Missing replay rows")
    for step, raw, row in zip(["start", *steps], snapshots, printed):
        state = json.loads(raw)
        a, b = state["A"], state["B"]
        left, approved = state["balance"], state["approved"]
        check(row.split() == [step, *buyer(a), *buyer(b), str(left)], f"Replay changed at {step}")
        check(approved == amount * sum(x["approved"] is True for x in (a, b)),
              "Approval total disagrees with decisions")
        trace.append((step, a["read"], b["read"], left, approved))
    return start, amount, trace, stats


def won(value):
    return "-" if value is None else f"₩{value:,}"


BG, FG, MUTED = "#0d1726", "#f5f8ff", "#b3c5dd"
CYAN, GREEN, GOLD, RED = "#86d6ff", "#82edcc", "#ffda85", "#ff9b90"


def rgb(color):
    return ";".join(map(str, bytes.fromhex(color[1:])))


def ink(text, fg, bg=BG):
    return f"\033[1;38;2;{rgb(fg)};48;2;{rgb(bg)}m{text}\033[0m"


def line(y, text, color=FG):
    check(1 < y < HEIGHT and len(text) <= WIDTH - 6, f"Line overflows at row {y}")
    return f"\033[{y};4H" + ink(text, color)


def page(number, title):
    return ("\033[?25l\033[2J\033[2;4H" + ink(" VERIFICABLE ", BG, GREEN)
            + ink(f"  {title:<32}{number}/4", MUTED))


def make_cast(goals, calls, runs, start, amount, trace, stats):
    theme = dict(fg=FG, bg=BG, palette=":".join([BG, RED, GREEN, GOLD, CYAN, FG, MUTED, FG]))
    events = [dict(version=2, width=WIDTH, height=HEIGHT, duration=SECONDS,
                   title="Verificable | Two refunds | Edited replay", theme=theme)]

    def show(at, data):
        events.append([at, "o", data])

    check(trace[2][1:3] == (start, start), "Both buyers must read the starting balance")
    body = page(1, "First failing schedule / split")
    body += line(4, f"Two {won(amount)} requests. Both read {won(start)}.", CYAN)
    body += line(6, f"{'Step':<9}{'A read':>10}{'B read':>10}{'Balance':>10}{'Approved':>11}", MUTED)
    for i, (step, a, b, left, paid) in enumerate(trace):
        row = f"{step:<9}{won(a):>10}{won(b):>10}{won(left):>10}{won(paid):>11}"
        body += line(7 + i, row, RED if paid > start else FG)
        if i >= 2:
            show(2 * (i - 2), body)
            body = ""

    body = page(2, "Rust threads")
    body += line(4, f"Two {won(amount)} requests. One {won(start)} balance.")
    body += line(6, f"{'Update':<18}{'Balance':>9}{'Approved':>12}{'Total':>11}", MUTED)
    for y, name in enumerate(("Mutex", "CAS", "Broken load/store"), 7):
        count, total, size, left = runs[name]
        label = "Split load/store" if name == "Broken load/store" else name
        body += line(y, f"{label:<18}{won(left):>9}{count:>10}/{total}{won(count * size):>11}",
                     RED if count == 2 else FG)
    show(7, body + line(11, "The balance alone hides the double refund.", GOLD))

    body = page(3, "Lean + property tests")
    body += line(4, "Lean    Rust contract and model proofs", CYAN)
    body += line(5, f"        next_balance  {goals} goals closed")
    body += line(6, "        Model         CAS and mutex conserve funds")
    body += line(8, "PBT     One Rust call at a time", CYAN)
    for y, (name, count) in enumerate(calls.items(), 9):
        body += line(y, f"        {name:<14}{count:,} inputs passed")
    show(12, body + line(12, "What happens when the requests overlap?", GOLD))

    body = page(4, "DST / all schedules")
    body += line(4, "How many schedules approved both refunds?", CYAN)
    body += line(6, f"{'Update':<20}{'Both approved':>15}{'Retries':>15}", MUTED)
    for y, (method, label) in enumerate((("split", "Split load/store"), ("cas", "CAS"),
                                        ("mutex", "Mutex")), 7):
        failures, paths, retries = stats[method]
        fraction = f"{failures}/{paths}"
        body += line(y, f"{label:<20}{fraction:>15}{retries:>15}", RED if failures else GREEN)
    total = sum(paths for _, paths, _ in stats.values())
    body += line(11, f"Rust and Lean agreed on all {total} replays.")
    show(SUMMARY_AT, body + line(12, "Check the balance and count the approvals.", GOLD))
    show(SECONDS, f"\033[{HEIGHT};1H\033[0m\033[?25h")
    return "".join(json.dumps(event, ensure_ascii=False, separators=(",", ":")) + "\n"
                   for event in events).encode()


def checksums(cast, gif):
    return (f"{hashlib.sha256(cast).hexdigest()}  refunds.cast\n"
            f"{hashlib.sha256(gif).hexdigest()}  refunds.gif\n")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Check both assets without rendering")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        goals, calls, runs = rust_checks(work)
        data = make_cast(goals, calls, runs, *simulation(work, runs))
        cast, gif, sums = HERE / "refunds.cast", HERE / "refunds.gif", HERE / "SHA256SUMS"
        if args.check:
            check(cast.read_bytes().replace(b"\r\n", b"\n") == data,
                  "The cast differs from the current results")
            check(sums.read_text(encoding="utf-8") == checksums(data, gif.read_bytes()),
                  "The recording differs from SHA256SUMS")
            print("The checked-in cast matches the fresh runs.")
            return
        source, preview = work / cast.name, work / gif.name
        source.write_bytes(data)
        # Hold the summary until the cursor is restored. Omit that last cursor-only frame.
        run("agg", "--font-family", "Menlo,DejaVu Sans Mono", "--font-size", "28",
            "--line-height", "1.3", "--idle-time-limit", "10", "--select", f"..{SECONDS - 1}",
            "--last-frame-duration", str(SECONDS - SUMMARY_AT),
            source, preview)
        image = preview.read_bytes()
        check(image.startswith(b"GIF89a"), "Expected an animated GIF")
        cast.write_bytes(data)
        gif.write_bytes(image)
        sums.write_bytes(checksums(data, image).encode())


if __name__ == "__main__":
    main()
