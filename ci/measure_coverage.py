"""Measure the coverage overhead for one file and a two-module Cargo project.

Run with python3 -I ci/measure_coverage.py after fetching locked dependencies
and installing matching llvm-tools-preview. Use the official Cargo. The script
adds two timers to a temporary copy and never edits the working tree.
"""
import json
import os
from pathlib import Path
import platform
import re
import shutil
from statistics import median
import subprocess
import tempfile
from time import perf_counter_ns

ROOT = Path(__file__).resolve().parents[1]
PAIRS = 6


def build(directory):
    files = subprocess.check_output(["git", "ls-files", "-z"], cwd=ROOT)
    for name in files.decode().split("\0"):
        if not name:
            continue
        dest = directory / name
        dest.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(ROOT / name, dest)
    runner = directory / "src/process.rs"
    text = runner.read_text()
    call = "let status = self.run_command(command, log, lock)?;"
    if text.count(call) != 1:
        raise ValueError("the process runner changed")
    runner.write_text(text.replace(call, f"""let began = Instant::now();
        {call}
        eprintln!("elapsed-ns {{log}} {{}}", began.elapsed().as_nanos());"""))
    subprocess.run(["cargo", "build", "--locked", "--offline", "--bin", "cargo-verificable",
                    "--target-dir", "target"], cwd=directory, check=True)
    return directory / "target/debug/cargo-verificable"


def fixture(project):
    src = project / "src"
    src.mkdir(parents=True)
    (project / "Cargo.toml").write_text("""[package]
name = "coverage_example"
version = "0.1.0"
edition = "2024"
[workspace]
[dependencies]
hax-lib = "=0.5.1"
""")
    branch = (ROOT / "tests/coverage/branch.rs").read_text()
    (src / "lib.rs").write_text("pub mod branch;\npub mod other;\n")
    (src / "branch.rs").write_text(branch)
    (src / "other.rs").write_text(branch.replace("x < 127", "x <= 127"))
    subprocess.run(["cargo", "generate-lockfile", "--offline"], cwd=project, check=True)


def measure(binary, project, single, coverage):
    args = [binary, "verificable", "test", "--seed", "82", "--cases", "1000", "--json"]
    if coverage:
        args.append("--coverage")
    if single:
        args.append("src/branch.rs")
    started = perf_counter_ns()
    cmd = subprocess.run(args, cwd=project, capture_output=True, text=True,
                         env=dict(os.environ, VERIFICABLE_INCREMENTAL="off"))
    total = perf_counter_ns() - started
    if cmd.returncode != 6:
        raise ValueError((cmd.returncode, cmd.stderr, cmd.stdout))
    result = json.loads(cmd.stdout)
    if coverage:
        counts = result["code_coverage"]
        if counts["status"] != "measured" or counts["lines"] != {
                "covered": 4 if single else 10, "total": 6 if single else 12}:
            raise ValueError(counts)
    stages = re.findall(r"^elapsed-ns (\S+) (\d+)$", cmd.stderr, re.MULTILINE)

    def elapsed(stage):
        durations = [int(ns) for label, ns in stages if label == stage]
        if len(durations) != (1 if single else 2):
            raise ValueError(stages)
        return sum(durations) / 1e6

    def evidence(row):
        row.pop("code_coverage", None)
        return row

    return (json.loads(cmd.stdout, object_hook=evidence),
            dict(build=elapsed("test-build") + (elapsed("coverage-build") if coverage else 0),
                 run=elapsed("test") + (elapsed("coverage-test") if coverage else 0),
                 total=total / 1e6))


def benchmark(binary, project, single):
    rows = {"plain": [], "coverage": []}
    expected = None
    for pair in range(PAIRS):
        for enabled in ((False, True) if pair % 2 == 0 else (True, False)):
            result, timings = measure(binary, project, single, enabled)
            if expected is not None and expected != result:
                raise ValueError("test results changed")
            expected = result
            rows["coverage" if enabled else "plain"].append(timings)
    stages = ("build", "run", "total")
    return {
        "runs_ms": rows,
        "median_ms": {key: {stage: median(r[stage] for r in runs) for stage in stages}
                      for key, runs in rows.items()},
        "median_added_ms": {
            stage: median(b[stage] - a[stage] for a, b in zip(rows["plain"], rows["coverage"]))
            for stage in stages
        },
    }


if __name__ == "__main__":
    revision = subprocess.check_output(["git", "rev-parse", "HEAD"], cwd=ROOT, text=True).strip()
    dirty = subprocess.check_output(["git", "status", "--porcelain", "--untracked-files=no"], cwd=ROOT)
    with tempfile.TemporaryDirectory() as temp:
        base = Path(temp).resolve()
        binary = build(base / "cli")
        project = base / "project"
        fixture(project)
        print(json.dumps(dict(host=platform.platform(), revision=revision, dirty=bool(dirty),
                              cargo=subprocess.check_output(["cargo", "--version"], text=True).strip(),
                              rust=subprocess.check_output(["rustc", "-Vv"], text=True),
                              file=benchmark(binary, project, True),
                              project=benchmark(binary, project, False)), indent=2))
