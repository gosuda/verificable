"""Record one refund before and after guarding the payout by request ID."""
import argparse
from dataclasses import dataclass
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import tempfile
from textwrap import dedent, indent

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
TEST = ("cargo", "test", "--locked", "--lib")
FAULT = ("fault", "--run", "--json")
BEFORE = """self.seen.insert(id);
self.paid += 100;"""
AFTER = """if self.seen.insert(id) {
    self.paid += 100;
}"""


def check(ok, reason):
    if not ok:
        raise SystemExit(reason)


def run(*args, cwd=ROOT, expect=0, **env):
    result = subprocess.run(args, cwd=cwd, capture_output=True, encoding="utf-8",
                            env=dict(os.environ, VERIFICABLE_INCREMENTAL="off",
                                     CARGO_TERM_COLOR="never", **env))
    check(result.returncode == expect,
          f"{args[0]} exited {result.returncode}, expected {expect}\n{result.stderr}")
    return result.stdout


def build_library():
    # Use the paths Cargo actually emitted. Dependencies can have separate build directories.
    output = run("cargo", "build", "--locked", "--lib", "--message-format=json")
    files = [Path(name) for message in map(json.loads, output.splitlines())
             if message["reason"] == "compiler-artifact" for name in message["filenames"]]
    lib, = [path for path in files if path.name == "libverificable.rlib"]
    search = sorted({path.parent for path in files})
    return ["--extern", f"verificable={lib}", *(f"-Ldependency={path}" for path in search)]


def one_test(output, name, filtered=0):
    tests = re.findall(r"^test (.+) \.\.\. (.+)$", output, re.M)
    summary = re.findall(r"^test result: (.+?); finished in ", output, re.M)
    check(tests == [(name, "ok")] and summary == [
        f"ok. 1 passed; 0 failed; 0 ignored; 0 measured; {filtered} filtered out"
    ], f"Expected one passing {name} test")
    return tests[0][0], summary[0].split(";")[0].removeprefix("ok. ")


def validate_campaign(report, code, name, fixed):
    # A failure can coexist with incomplete evidence. Require exactly these two injections.
    site, = report["sites"]
    key = site["id"]
    check(re.fullmatch("[0-9a-f]{64}", key), "Invalid refund site ID")
    lines = code.splitlines()
    start = lines.index("    pub fn refund(&mut self, id: u64) -> Result<(), &'static str> {")
    end = lines.index("    }", start)
    payout = dedent("\n".join(lines[start + 1:end - 1]))
    check(payout == (AFTER if fixed else BEFORE) and lines[end - 1] == "        Ok(())",
          "Unexpected refund implementation")
    lost = dict(id=key, nth=1, action="lose-response", status="passed" if fixed else "failed")
    if not fixed:
        lost["failed_tests"] = [f"suite 1: {name}"]
    observation, = report["observations"]
    fingerprints = {name: report["resume"].get(name) for name in
                    ("workspace_sha256", "inventory_sha256", "scope_sha256")}
    calls = observation.get("calls_sha256")
    check(all(isinstance(s, str) and re.fullmatch("[0-9a-f]{64}", s)
              for s in [calls, *fingerprints.values()]), "Invalid campaign fingerprint")
    elapsed = report["timing"]["elapsed_ms"]
    costs = report["timing"]["attempt_ms"]
    check(isinstance(costs, list) and len(costs) == 2
          and all(type(ms) is int and ms >= 0 for ms in [elapsed, *costs])
          and sum(costs) <= elapsed, "Expected two measured attempts")
    expected = dict(
        sites=[dict(id=key, file="src/lib.rs", function="Store::refund", line=start + 1,
                    end_line=end + 1, write=False, reason=None)],
        original_tests=1, status="tested" if fixed else "failed", exit_code=6 if fixed else 7,
        summary=dict(found=1, eligible=1, discovered=1, held=0, skipped_by_reason={},
                     selected=1, reached=1, tested=1, planned=2, attempted=2, injected=2,
                     interrupted=0, remaining=0, unobserved=0,
                     passed=2 if fixed else 1, failed=0 if fixed else 1, not_reached=0, incomplete=0),
        observations=[dict(id=key, status="observed", calls=1, successful=1, calls_sha256=calls)],
        remaining=[], unobserved=[], timed_out=False,
        timing=dict(elapsed_ms=elapsed, attempt_ms=costs),
        resume=dict(schema=1, checkpointed=False, restored_attempts=0, **fingerprints),
        attempts=[dict(id=key, nth=1, action="fail", status="passed"), lost],
    )
    # Compare JSON types too. In Python, True == 1 and False == 0.
    check(json.dumps(report, sort_keys=True) == json.dumps(expected, sort_keys=True),
          f"Unexpected fault results for {name}: {report}")
    return payout.splitlines()


def measure(output, fixed):
    one_test(output, "trace_lost_reply", filtered=1)
    rows = re.findall(r"^id=(\d+) paid=(\d+) reply=(.+)$", output, re.M)
    check(rows == [("7", "100", "Err(ResponseLost)"), ("7", "100" if fixed else "200", "Ok(())")],
          f"Unexpected Plan trace: {rows}")
    return int(rows[0][0]), tuple(int(row[1]) for row in rows)


@dataclass
class Run:
    code: str
    test: str
    passed: str
    payout: list
    report: dict
    request: int
    paid: tuple


def exercise(project, code, library, fixed):
    (project / "src").mkdir(parents=True)
    (project / "Cargo.toml").write_text(
        '[package]\nname = "refund"\nversion = "0.1.0"\nedition = "2024"\n[workspace]\n',
        encoding="utf-8")
    source = project / "src/lib.rs"
    source.write_bytes(code.encode())
    run("cargo", "generate-lockfile", "--offline", cwd=project)
    target = str(project / "target")
    baseline = run(*TEST, cwd=project, CARGO_TARGET_DIR=target, CARGO_BUILD_BUILD_DIR=target)
    test, passed = one_test(baseline, "retry_pays_once")
    output = run("cargo", "run", "--locked", "--quiet", "--manifest-path", ROOT / "Cargo.toml",
                 "--bin", "cargo-verificable", "--", *FAULT, cwd=project, expect=6 if fixed else 7)
    report = json.loads(output)
    payout = validate_campaign(report, code, test, fixed)

    # The CLI names the failed test but does not report the payout. Compile the
    # Plan test only after the campaign, outside Cargo's test discovery.
    check(source.read_bytes() == code.encode(), "The refund source changed during the campaign")
    (project / "trace.rs").write_bytes((HERE / "trace.rs").read_bytes())
    trace = project / ("trace.exe" if os.name == "nt" else "trace")
    run("rustc", "--edition=2024", "--test", "trace.rs", *library, "-o", trace, cwd=project)
    request, paid = measure(run(trace, "--exact", "trace_lost_reply", "--show-output", cwd=project),
                            fixed)
    print(f"{project.name} | cargo test | {test} | {passed}")
    for attempt in report["attempts"]:
        print(f"  {attempt['action']} {attempt['status']}")
    print(f"  fault --run | {report['status']} (exit {report['exit_code']})")
    print(f"  Separate Plan test | ID {request} | {paid[0]} -> {paid[1]} cents")
    return Run(code, test, passed, payout, report, request, paid)


def collect(work):
    original = (HERE / "refund.rs").read_text(encoding="utf-8")
    old, new = (indent(block, " " * 8) for block in (BEFORE, AFTER))
    check(original.count(old) == 1, "Expected the original unconditional payout")
    fixed = original.replace(old, new)
    library = build_library()
    before = exercise(work / "before", original, library, False)
    after = exercise(work / "after", fixed, library, True)
    check(before.report["sites"][0]["id"] != after.report["sites"][0]["id"],
          "The changed method must have a new site ID")
    return before, after


WIDTH, HEIGHT, SECONDS, SUMMARY_AT = 54, 15, 30, 25
BG, PANEL, FG, MUTED = "#0c1625", "#1d3048", "#f4f8ff", "#b4c8e0"
BLUE, GREEN, GOLD, RED = "#8bd8ff", "#80edc5", "#ffda85", "#ff988d"


def paint(row, text, color=FG, x=4, bg=BG):
    check(1 < row < HEIGHT and x >= 4 and x + len(text) <= WIDTH - 2
          and text.isascii() and text.isprintable(), f"Invalid row {row}: {text!r}")
    fg, back = (";".join(map(str, bytes.fromhex(c[1:]))) for c in (color, bg))
    return f"\033[{row};{x}H\033[1;38;2;{fg};48;2;{back}m{text}\033[0m"


def page(number, title):
    return ("\033[?25l\033[2J" + paint(2, " VERIFICABLE ", BG, bg=GREEN)
            + paint(2, title, FG, 19) + paint(2, f"{number}/4", MUTED, 49))


def prompt(row, command):
    return paint(row, " $ ", GREEN, bg=PANEL) + paint(row, " ".join(command).ljust(45), FG, 7, PANEL)


def make_cast(before, after):
    theme = dict(fg=FG, bg=BG, palette=":".join([BG, RED, GREEN, GOLD, BLUE, FG, MUTED, FG]))
    events = [dict(version=2, width=WIDTH, height=HEIGHT, duration=SECONDS,
                   title="Verificable | A lost refund reply | Edited replay", theme=theme)]

    def show(at, data):
        events.append([at, "o", data])

    # Only show snippets that were compiled. The expectation comes from the unchanged assertion.
    test = before.code.split("let mut store = Store::default();\n")[1].split("\n}")[0]
    retry = dedent(test).splitlines()
    request = before.request
    expected, = map(int, re.findall(r"assert_eq!\(store\.paid, (\d+)\);", test))
    check(re.findall(r"store\.refund\((\d+)\)", test) == [str(request)] * 2
          and expected == 100 and request == after.request and test in after.code,
          "The plan and retry test must agree")
    method = before.report["sites"][0]["function"]
    body = page(1, "One refund per ID") + prompt(4, TEST)
    body += paint(4, f" {before.passed} ", BG, 42, GREEN)
    body += paint(6, method, BLUE)
    for row, line in enumerate(before.payout, 7):
        body += paint(row, line, FG, 6)
    body += paint(10, before.test, BLUE)
    for row, line in enumerate(retry, 11):
        body += paint(row, line, GOLD if row == 14 else FG, 6)
    show(0, body)

    command = ("cargo", "verificable", *FAULT)
    fail, lost = before.report["attempts"]
    show(7, page(2, "Inject one fault at a time") + prompt(4, command)
         + paint(6, fail["action"], BLUE) + paint(6, fail["status"], GREEN, 46)
         + paint(7, "The first call fails. The retry pays once.", MUTED))
    failed_test = lost["failed_tests"][0].split(": ")[1]
    show(9, paint(9, lost["action"], BLUE) + paint(9, lost["status"], RED, 46)
         + paint(10, "The refund succeeds. The reply is lost.", MUTED)
         + paint(13, f" exit {before.report['exit_code']} ", BG, bg=RED)
         + paint(13, f"{failed_test} {before.report['status']}", RED, 14))

    def bar(row, paid):
        width = 15 * paid // expected
        return (paint(row, " " * 30, BG, 6, PANEL) + paint(row, " " * 15, BG, 6, GREEN)
                + paint(row, " " * (width - 15), BG, 21, RED)
                + paint(row, f"{paid} cents", RED if paid > expected else GREEN, 43))

    first, final = before.paid
    show(13, page(3, "One ID, two payments")
         + paint(4, "Separate Plan test", BLUE) + paint(4, "Action::LoseResponse", MUTED, 32)
         + paint(6, f"1  Refund ID {request} saved. Reply lost.")
         + bar(7, first))
    show(15, paint(9, f"2  Retry ID {request}. Reply received.") + bar(10, final)
         + paint(13, f" Expected {expected} cents ", BG, bg=GOLD)
         + paint(13, f" Paid {final} cents ", BG, 36, RED))

    body = page(4, "Pay only for a new ID")
    for row, line in enumerate(after.payout, 4):
        body += paint(row, line, GREEN if row == 4 else FG, 6)
    show(20, body + paint(4, " NEW ", BG, 47, GREEN))
    fail, lost = after.report["attempts"]
    show(22, prompt(8, command)
         + paint(9, fail["action"], BLUE, 6) + paint(9, fail["status"], GREEN, 13)
         + paint(9, lost["action"], BLUE, 28) + paint(9, lost["status"], GREEN, 44))
    first, final = after.paid
    show(23, paint(11, f"Separate Plan test  /  ID {after.request}", MUTED)
         + paint(11, f"{first} -> {final} cents", GREEN, 36))
    show(SUMMARY_AT, paint(13, f" {after.report['status']}   exit {after.report['exit_code']} ", BG, bg=GREEN)
         + paint(14, "Selected faults passed the existing assertions."))
    show(SECONDS, f"\033[{HEIGHT};1H\033[0m\033[?25h")
    return "".join(json.dumps(event, separators=(",", ":")) + "\n" for event in events).encode()


def checksums(directory):
    entries = []
    for name in ("refund.rs", "trace.rs", "lost-reply.cast", "lost-reply.gif"):
        content = (directory / name).read_bytes()
        if not name.endswith(".gif"):
            content = content.replace(b"\r\n", b"\n")
        entries.append(f"{hashlib.sha256(content).hexdigest()}  {name}\n")
    return "".join(entries)


def verify_files(directory, data):
    cast = (directory / "lost-reply.cast").read_bytes().replace(b"\r\n", b"\n")
    check(cast == data, "The cast differs from the fresh results")
    check((directory / "SHA256SUMS").read_text(encoding="utf-8") == checksums(directory),
          "The Rust sources or recording differ from SHA256SUMS")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="Rerun and compare without rendering")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory() as tmp:
        work = Path(tmp)
        data = make_cast(*collect(work))
        if args.check:
            verify_files(HERE, data)
            print("The recording matches both fresh runs.")
            return
        source, preview = work / "lost-reply.cast", work / "lost-reply.gif"
        source.write_bytes(data)
        run("agg", "--font-family", "Menlo,DejaVu Sans Mono", "--font-size", "28",
            "--line-height", "1.3", "--idle-time-limit", "10", "--select", f"..{SECONDS - 1}",
            "--last-frame-duration", str(SECONDS - SUMMARY_AT), source, preview)
        image = preview.read_bytes()
        check(image.startswith(b"GIF89a"), "Expected an animated GIF")
        (HERE / source.name).write_bytes(data)
        (HERE / preview.name).write_bytes(image)
        (HERE / "SHA256SUMS").write_bytes(checksums(HERE).encode())


if __name__ == "__main__":
    main()
