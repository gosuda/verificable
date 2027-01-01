"""Build from cached dependencies, test the direct Tokio baseline and time issue 28."""
import argparse
import hashlib
import json
import os
from pathlib import Path
import platform
import shutil
import subprocess
import tempfile
import time


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
EXAMPLE = ROOT / "examples" / "allocation"
SEEDS = [0, 1, 7, 42, 2026]
SECONDS = 15
BUILD = ["cargo", "build", "--locked", "--offline", "--features", "tokio",
         "--example", "allocation", "--quiet", "--message-format=json-render-diagnostics"]
PROFILE = dict(CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_DEV_STRIP="none",
               CARGO_INCREMENTAL="0", CARGO_BUILD_JOBS="2")
LIMIT = (["prlimit", "--as=268435456", "--"] if platform.system() == "Linux"
         and shutil.which("prlimit") else [])


def check(ok, message):
    if not ok:
        raise SystemExit(message)


def timed(command, *, cwd=ROOT, timeout=SECONDS, env=None):
    start = time.monotonic_ns()
    result = subprocess.run(command, cwd=cwd, stdout=subprocess.PIPE, check=True,
                            text=True, encoding="utf-8", timeout=timeout, env=env)
    return result.stdout, time.monotonic_ns() - start


def source(path):
    text = path.read_text(encoding="utf-8")
    return dict(lines=len(text.splitlines()), sha256=hashlib.sha256(text.encode()).hexdigest())


def baseline(tmp, artifacts):
    # Apply the inverse port to temporary copies. Compile the result against
    # exactly the Tokio library that Cargo built for the example.
    names = ["controller.rs", "wire.rs"]
    for name in names:
        (tmp / name).write_bytes((EXAMPLE / name).read_text(encoding="utf-8").encode())
    shutil.copyfile(HERE / "direct.rs", tmp / "direct.rs")
    patch = HERE / "port.diff"
    apply = ["git", "apply", "--no-index", "--unidiff-zero"]
    stats, _ = timed([*apply, "--numstat", patch], cwd=tmp)
    timed([*apply, "--reverse", patch], cwd=tmp)
    changes = {}
    for line in stats.splitlines():
        add, remove, name = line.split("\t")
        changes[name] = dict(added=int(add), removed=int(remove), direct=source(tmp / name))
    check(sorted(changes) == names, "expected a controller and codec patch")

    tokio, = [item for item in artifacts if item["target"]["name"] == "tokio"]
    library, = [path for path in tokio["filenames"] if path.endswith(".rlib")]
    dirs = {Path(path).parent for item in artifacts for path in item["filenames"]
            if path.endswith((".rlib", ".dylib", ".so", ".dll"))}
    rustc = ["rustc", "--edition=2024", "-Dwarnings", "--extern", f"tokio={library}"]
    for directory in sorted(dirs):
        rustc.extend(["-L", f"dependency={directory}"])
    _, compile_ns = timed([*rustc, "direct.rs"], cwd=tmp, timeout=120)
    _, run_ns = timed([*LIMIT, tmp / "direct"], cwd=tmp)
    return dict(changes=changes, compile_ns=compile_ns, run_ns=run_ns,
                tokio=tokio["package_id"].rsplit("@", 1)[-1])


def witness(binary, name, counts):
    saved = HERE / "raw" / f"{name}.case"
    text, record_ns = timed([*LIMIT, binary, "record", name])
    check(text == saved.read_text(encoding="utf-8"), f"{name} recording changed")
    exact, replay_ns, outcomes, retry_ns = [], [], [], []
    for _ in SEEDS:
        result, ns = timed([*LIMIT, binary, "replay", name, saved])
        exact.append(json.loads(result))
        replay_ns.append(ns)
        result, ns = timed([*LIMIT, binary, "retry", name, saved])
        retry = json.loads(result)
        check(retry["replay_mode"] == "input_only" and retry["input"] == counts["input"],
              "unexpected Tokio retry")
        outcomes.append(retry["outcome"])
        retry_ns.append(ns)
    minimum = min(map(int, counts[name]["failure_lengths"]))
    check(all(row == exact[0] for row in exact) and exact[0]["replay_mode"] == "controlled_path"
          and exact[0]["decisions"] == minimum and exact[0]["states"] == minimum + 2,
          "inconsistent shortest replay")
    return dict(record_ns=record_ns, replay=exact[0], replay_ns=replay_ns,
                tokio_input_only=outcomes, retry_ns=retry_ns)


def measure(tmp):
    if platform.system() == "Darwin":
        check(shutil.disk_usage(tmp).free >= 8 * 2**30, "less than 8 GiB free on macOS")
    env = dict(os.environ, **PROFILE, CARGO_TARGET_DIR=str(tmp / "target"))
    messages, build_ns = timed(BUILD, env=env, timeout=600)
    artifacts = [json.loads(line) for line in messages.splitlines()]
    artifacts = [m for m in artifacts if m["reason"] == "compiler-artifact"]
    binary, = [m["executable"] for m in artifacts if m["target"]["name"] == "allocation"]
    direct = baseline(tmp, artifacts)
    trials, reference = [], None
    for seed in SEEDS:
        text, ns = timed([*LIMIT, binary, "run", str(seed)])
        result = json.loads(text)
        check(result.pop("seed") == seed and result["exhaustive"], "incomplete search")
        if reference is None:
            reference = result
        check(reference == result, "exhaustive results changed across seeds")
        trials.append(dict(seed=seed, wall_ns=ns))
    controls = {name: witness(binary, name, reference["negative_controls"])
                for name in ("overwrite", "short")}
    files = sorted(EXAMPLE.glob("*.rs")) + [ROOT / "src/testing/sim/stream.rs",
                                           HERE / "direct.rs", HERE / "port.diff"]
    return dict(system=platform.system(), kernel=platform.release(), machine=platform.machine(),
                python=platform.python_version(), rustc=timed(["rustc", "-V"])[0].strip(),
                cargo=timed(["cargo", "-V"])[0].strip(), build=BUILD, env=PROFILE, build_ns=build_ns,
                trial_timeout_seconds=SECONDS, address_space_limit_mib=256 if LIMIT else None,
                sources={p.name: source(p) for p in files}, direct=direct,
                trials=trials, result=reference, witnesses=controls)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--check", action="store_true", help="check the saved counts and sources")
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix="allocation-") as directory:
        measured = measure(Path(directory))
    if args.check:
        saved = json.loads((HERE / "raw" / "results.json").read_text(encoding="utf-8"))
        check([t["seed"] for t in saved["trials"]] == SEEDS, "trial seeds changed")
        for field in ["sources", "result"]:
            check(measured[field] == saved[field], f"{field} changed")
        check(measured["direct"]["changes"] == saved["direct"]["changes"], "port changed")
        for name, data in measured["witnesses"].items():
            check(data["replay"] == saved["witnesses"][name]["replay"], f"{name} replay changed")
        print("Direct Tokio smoke test, source counts, searches and shortest replays matched.")
    else:
        print(json.dumps(measured, indent=2))
