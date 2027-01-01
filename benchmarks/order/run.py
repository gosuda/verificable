"""Collect a fresh, serial comparison. Run check.py on the resulting gzip file."""
import argparse
import gzip
import json
import os
from pathlib import Path
import platform
import shlex
import shutil
import subprocess
import sys
from tempfile import TemporaryDirectory
from time import perf_counter_ns

from arms import (CASES, CLI_FLAGS, HERE, WATCHDOG, budget, deviations, digest, inputs,
                  ladders, require, schedule, scripts, sources, subject)
from dependencies import BUILD, ROOT, lean_path, library_paths

LEAN = ["lean", "-DwarningAsError=true"]
REPLAYS = ["Correspondence", "Review", "Trial"]
GENERATED = ["Correspondence.lean", "Check.lean", "VerificableProof.lean",
             "Subject/Extraction.lean", "Subject/Extraction/Types.lean",
             "Subject/Extraction/Funs.lean", "Subject/Extraction/Specs.lean",
             "Subject/Extraction/ProofObligations.lean"]


def invoke(args, cwd, env, timeout=WATCHDOG):
    start = perf_counter_ns()
    result = subprocess.run(args, cwd=cwd, env=env, text=True, timeout=timeout,
                            stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    return {"exit": result.returncode, "ns": perf_counter_ns() - start, "log": result.stdout}


def build_module(directory, module, source, env):
    (directory / f"{module}.lean").write_text(source)
    result = invoke([*LEAN, "-o", f"{module}.olean", f"{module}.lean"], directory, env)
    require(result["exit"] == 0, f"{module} build failed\n{result['log']}")
    return dict(result, sha256=digest(source))


def witness(work, env):
    src = work / "rust/src"
    src.mkdir(parents=True)
    for ext in ("toml", "lock"):
        shutil.copyfile(ROOT / f"lean/input.{ext}", src.parent / f"Cargo.{ext}")
    for path in ("false.rs", "held_out.rs", "witness.rs"):
        shutil.copyfile(HERE / path, src / ("lib.rs" if path == "witness.rs" else path))
    target = str(src.parent / "target")
    env = dict(env, CARGO_TARGET_DIR=target, CARGO_BUILD_BUILD_DIR=target)
    args = ["cargo", "test", "--offline", "--locked", "--lib", "--", "--test-threads=1"]
    result = invoke(args, src.parent, env)
    require(result["exit"] == 0, result["log"])
    shutil.rmtree(target)
    return [s for s in result["log"].splitlines() if s.startswith("test ") and s.endswith(" ... ok")]


def setup(cli, env, work, split, source):
    path = work / f"{split}.rs"
    path.write_text(source)
    keep = work / split
    start = perf_counter_ns()
    proc = subprocess.run([cli, *CLI_FLAGS, keep, path], cwd=work, text=True, env=env,
                          stdout=subprocess.PIPE)
    elapsed = perf_counter_ns() - start
    require(proc.returncode in (0, 1), f"unexpected CLI exit {proc.returncode} for {split}")
    shutil.rmtree(keep / "target")
    lean = keep / "proofs/lean"
    require((keep / "src/lib.rs").read_bytes() == source.encode(), "Rust source changed")
    for rel in ("Audit.lean", "SpecAudit.lean", "CorrespondenceAudit.lean",
                "Vermilion/Obligations.lean", "lake-manifest.json"):
        require((lean / rel).read_bytes() == (ROOT / "lean" / rel).read_bytes(), rel)
    logs = ["hax", "lean", "correspondence"]
    if not proc.returncode:
        logs += ["audit", "correspondence-replay", "spec-replay", "replay"]
    return {"split": split, "exit": proc.returncode, "ns": elapsed, "cli": json.loads(proc.stdout),
            "rust": digest(source), "modules": {p: digest((lean / p).read_bytes()) for p in GENERATED},
            "proof": (lean / "VerificableProof.lean").read_text(),
            "check": (lean / "Check.lean").read_text(), "messages": (keep / "messages.log").read_text(),
            "logs": {k: (keep / f"{k}.log").read_text() for k in logs}}


def one_trial(work, data, libs, env, i, case, arm, variant=None):
    name = subject(case)
    split = CASES[name]
    setup_row = data[split]
    obj = work / split / "proofs/lean" / BUILD
    proof, check = scripts(setup_row["proof"], setup_row["check"], name, budget(case))
    with TemporaryDirectory(dir=work) as temp:
        trial = Path(temp)
        env = dict(env, LEAN_PATH=lean_path([trial, work / (variant or arm), work / "meter", obj, *libs]))
        (trial / "Trial.lean").write_text(proof)
        (trial / "Review.lean").write_text(check)
        result = invoke([*LEAN, "--json", "-o", "Trial.olean", "Trial.lean"], trial, env)
        row = {"round": i, "case": case, "arm": arm, "watchdog_s": WATCHDOG,
               "proof": digest(proof), "check": digest(check), "prove": result}
        if result["exit"] == 0:
            row["audit"] = invoke([*LEAN, "-o", "Review.olean", "Review.lean"], trial, env)
            if row["audit"]["exit"] == 0:
                row["replay"] = [invoke(["leanchecker", "-v", module], trial, env)
                                 for module in REPLAYS]
        return row


def collect(work, cli, packages):
    libs = library_paths(packages)
    rust = subprocess.check_output(["rustup", "run", "1.100.1", "rustc", "--print", "sysroot"],
                                   text=True).strip()
    # Scope the Lake adapter to these CLI subprocesses. No project or global
    # settings change, and all produced objects live inside the temporary tree.
    adapter = work / "lake"
    cmd = [sys.executable, "-B", str(HERE / "dependencies.py"), str(packages)]
    adapter.write_text("#!/bin/sh\nexec " + shlex.join(cmd) + ' "$@"\n')
    adapter.chmod(0o700)
    env = dict(os.environ, PATH=os.pathsep.join([rust + "/bin", str(work), os.environ["PATH"]]),
               TMPDIR=str(work), LEAN_NUM_THREADS="1", ELAN_TOOLCHAIN="leanprover/lean4:v4.36.0",
               VERIFICABLE_INCREMENTAL="fresh", CARGO_NET_OFFLINE="true", CARGO_BUILD_JOBS="2",
               CARGO_INCREMENTAL="0", CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0",
               CARGO_PROFILE_DEV_STRIP="none", CARGO_PROFILE_TEST_STRIP="none")
    tools = {"cargo": ["cargo", "--version"], "cli": [cli, "--version"],
             "lean": ["lean", "--githash"],
             "nightly": ["rustup", "run", "nightly-2026-11-25", "rustc", "--version"]}
    versions = {k: subprocess.check_output(v, cwd=work, env=env, text=True).strip()
                for k, v in tools.items()}
    yield {"format": 1, "platform": [sys.platform, platform.machine()], "tools": versions,
           "inputs": sources(), "cli_flags": CLI_FLAGS, "tests": witness(work, env)}

    data = {}
    for split, source in inputs().items():
        print("Fresh CLI", split, flush=True)
        data[split] = setup(cli, env, work, split, source)
        yield data[split]

    # leanchecker infers module names relative to search roots. A parent
    # of the subject build directory would hide the name Correspondence.
    meter = work / "meter"
    meter.mkdir()
    env["LEAN_PATH"] = lean_path([meter, work / "tuning/proofs/lean" / BUILD, *libs])
    builds = {"Meter": build_module(meter, "Meter", (HERE / "Meter.lean").read_text(), env)}
    arms = ladders()
    for arm, source in arms.items():
        directory = work / arm
        directory.mkdir()
        builds[arm] = build_module(directory, "Order", source, env)
    yield {"builds": builds}

    for i, case, arm in schedule():
        row = one_trial(work, data, libs, env, i, case, arm)
        print(i, case, arm, "Lean exit", row["prove"]["exit"], flush=True)
        yield row
        # Never continue collecting after a failed kernel replay.
        if row["prove"]["exit"] == 0:
            require(row["audit"]["exit"] == 0 and all(r["exit"] == 0 for r in row["replay"]),
                    f"failed audit or replay for {case}/{arm}")

    for label, source in deviations(arms["identity"]).items():
        directory = work / label
        directory.mkdir()
        build = build_module(directory, "Order", source, env)
        row = one_trial(work, data, libs, env, 0, "increment", "identity", label)
        print("Negative comparison control", label, flush=True)
        yield {"control": label, "build": build, "trial": row}


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--cli", type=Path, required=True)
    parser.add_argument("--packages", type=Path, required=True)
    parser.add_argument("--scratch", type=Path, required=True, help="private parent for --keep")
    parser.add_argument("--out", type=Path, required=True, help="new .jsonl.gz file")
    args = parser.parse_args()
    with TemporaryDirectory(dir=args.scratch.resolve()) as temp, args.out.open("xb") as output:
        with gzip.GzipFile(filename="", mode="wb", fileobj=output, mtime=0) as raw:
            for row in collect(Path(temp), args.cli.resolve(), args.packages.resolve()):
                line = json.dumps(row, ensure_ascii=False, separators=(",", ":"))
                require(temp not in line and str(Path.home()) not in line, "private path in evidence")
                raw.write((line + "\n").encode())
                raw.flush()


if __name__ == "__main__":
    main()
