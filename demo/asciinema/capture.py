"""Replay the packet regression with real Cargo tests and the installed verifier."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import shlex
import shutil
import subprocess
import tempfile

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
FIXED = (ROOT / "cases/packet.rs").read_bytes()
TRANSFORM = "s/length < 4097/length < 4096/"
BUG = subprocess.check_output(["sed", TRANSFORM], input=FIXED)
ENV = dict(os.environ, CARGO_TERM_COLOR="never", RUST_TEST_THREADS="1")
evidence = {}


def check(ok, reason):
    if not ok:
        raise SystemExit(reason)


def digest(source):
    return hashlib.sha256(source).hexdigest()


def run(key, command, expected=0, *, cwd=None, keep=lambda line: True):
    shown = 'python3 ci/cache.py "$RUNNER_TEMP"' if key == "timing" else command
    print("$", shown, flush=True)
    result = subprocess.run(shlex.split(command), cwd=cwd, env=ENV,
                            text=True, stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    if result.returncode != expected:
        # No retained workspace, build output or environment in the public record.
        raise SystemExit(f"{shown} exited {result.returncode}, expected {expected}")
    lines = [line for line in result.stdout.splitlines() if keep(line)]
    check(lines, f"No evidence from {shown}")
    evidence[key] = dict(command=shown, exit=result.returncode, lines=lines)
    print(*lines, f"[exit {result.returncode}]", sep="\n", flush=True)
    return lines


def test(key, count, fails=False):
    lines = run(key, "cargo test --locked --test lengths", 101 if fails else 0,
                keep=lambda s: s.startswith(("running ", "test ", "assertion ",
                                             "  left:", " right:")))
    check(f"running {count} tests" in lines, "Unexpected test count")
    check(sum(s.endswith(" ... ok") for s in lines) == count - int(fails),
          "Unexpected pass count")
    if fails:
        check("test accept_4096 ... FAILED" in lines and
              "  left: false" in lines and " right: true" in lines,
              "Missing native boundary failure")
    elif count == 6:
        check("test accept_4096 ... ok" in lines, "Missing repaired boundary")


def verify():
    lines = run("open", "cargo verificable --keep rejected packet.rs", 1,
                keep=lambda s: s.startswith(("verificable: Vermilion left a goal open",
                                              "VERIFICABLE GOALS valid_length ",
                                              "DIAGNOSTICS OPEN")) or
                ("⊢" in s and "length < 4096#u32" in s and "length ≤ 4096#u32" in s))
    check("VERIFICABLE GOALS valid_length 3" in lines and "DIAGNOSTICS OPEN" in lines
          and any("⊢" in s for s in lines), "Missing open length obligation")
    check(Path("rejected/src/lib.rs").read_bytes() == BUG, "Rejected input differs")
    check(not Path("rejected/replay.log").exists(), "Unexpected replay")
    lean = Path("rejected/proofs/lean")
    shutil.copyfile(ROOT / "ci/Witness.lean", lean / "Witness.lean")
    lines = run("witness", "lake env lean -DwarningAsError=true Witness.lean", cwd=lean,
                keep=lambda s: "rejected_boundary" in s or "refutes_contract" in s)
    check(all(any(name in s for s in lines) for name in ["rejected_boundary", "refutes_contract"]),
          "Missing Lean witness")


def prove():
    lines = run("closed", "cargo verificable --keep fixed packet.rs",
                keep=lambda s: s.startswith(("verified subject.", "replayed ")))
    check(any(s.startswith("verified subject.valid_length.spec.proof goals=3 ") for s in lines)
          and any(s.startswith("verified subject.increment.spec.proof goals=2 ") for s in lines)
          and "replayed 2 theorem(s) vrml=grind,grind,grind,grind,grind" in lines,
          "Incomplete proof record")
    check(Path("fixed/src/lib.rs").read_bytes() == FIXED, "Fixed input differs")
    for name in ["Specs.lean", "ProofObligations.lean"]:
        path = Path("proofs/lean/Subject/Extraction") / name
        check((Path("rejected") / path).read_bytes() == (Path("fixed") / path).read_bytes(),
              f"Changed contract: {name}")
    check(run("kernel", "cat fixed/replay.log") == ["replaying VerificableProof"],
          "Missing kernel replay")


def demonstrate(tests_only):
    check(len(BUG) == len(FIXED) and sum(a != b for a, b in zip(BUG, FIXED)) == 1
          and BUG.replace(b"length < 4096", b"length < 4097") == FIXED, "Bad mutation")
    evidence["sha256"] = {"bug": digest(BUG), "fixed": digest(FIXED)}
    print("SHA-256", evidence["sha256"])
    manifest = (ROOT / "lean/input.toml").read_bytes()
    Path("Cargo.toml").write_bytes(manifest + b'\n[lib]\npath = "packet.rs"\n')
    shutil.copyfile(ROOT / "lean/input.lock", "Cargo.lock")
    Path("tests").mkdir()
    source = Path("packet.rs")
    source.write_bytes(BUG)
    tests = Path("tests/lengths.rs")
    tests.write_bytes((HERE / "examples.rs").read_bytes())
    run("source", "tail -n 4 packet.rs")
    test("examples", 5)
    check(source.read_bytes() == BUG, "Test input differs")
    if not tests_only:
        verify()
    tests.write_bytes(tests.read_bytes() + b"\n" + (HERE / "boundary.rs").read_bytes())
    run("additional", "tail -n 4 tests/lengths.rs")
    test("failure", 6, True)
    check(source.read_bytes() == BUG, "Boundary test input differs")
    Path("fixed.rs").write_bytes(FIXED)
    run("diff", "diff -u packet.rs fixed.rs", 1, keep=lambda s: s.startswith(("- ", "+ ")))
    source.write_bytes(FIXED)
    test("success", 6)
    check(source.read_bytes() == FIXED, "Fixed test input differs")
    if not tests_only:
        prove()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--tests-only", action="store_true", help="Skip all Lean checks")
    mode.add_argument("--ci", action="store_true", help="Include disposable-runner cache check")
    parser.add_argument("--json", type=Path, help="Save selected output and exit codes")
    args = parser.parse_args()
    if args.ci:
        check(os.environ.get("GITHUB_ACTIONS") == "true", "Use a fresh Actions runner")
        run("version", "cargo verificable --version")
        run("timing", "python3 ci/cache.py " + shlex.quote(os.environ["RUNNER_TEMP"]),
            cwd=ROOT, keep=lambda s: s.startswith(("good elapsed ", "warm elapsed ",
                                                   "Reused four common objects.")))
        for label in ["good", "warm"]:
            check((Path(os.environ["RUNNER_TEMP"]) / label / "src/lib.rs").read_bytes() == FIXED,
                  "Timed input differs")
    previous = Path.cwd()
    with tempfile.TemporaryDirectory(prefix="packet-") as directory:
        os.chdir(directory)
        try:
            demonstrate(args.tests_only)
        finally:
            os.chdir(previous)
    if args.json:
        args.json.write_text(json.dumps(evidence, indent=2, ensure_ascii=False) + "\n")
    if args.ci:
        data = json.dumps(evidence, ensure_ascii=False, separators=(",", ":"))
        check(len(data.encode()) < 8000, "Unexpected excerpt size")
        print("::notice title=Packet evidence::" + data.replace("%", "%25"))
        with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as summary:
            print("### Packet boundary · selected command output\n", file=summary)
            print("The open goal and the independent 4096 check are separate steps.\n", file=summary)
            print("```text", file=summary)
            for record in evidence.values():
                if "command" in record:
                    print("$", record["command"], file=summary)
                    print(*record["lines"], f'[exit {record["exit"]}]\n', sep="\n", file=summary)
            print("```", file=summary)
