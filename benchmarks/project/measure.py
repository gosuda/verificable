"""Measure a pinned public crate in a disposable directory. Python 3.12+, Unix."""

import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tarfile
import tempfile
import time
from pathlib import Path


CRATE = "fancy-regex-0.20.0"
URL = f"https://static.crates.io/crates/fancy-regex/{CRATE}.crate"
SHA256 = "20ed7f62ce0ae0da1a8b93c3c7104ab7e0760a74491e097c701fff966e945390"
REVISION = "031e5e569ab9f142abb466dfd51a5230c398bf9d"
CARGO = ["cargo", "test", "--locked", "--offline", "--lib", "--tests"]


def require(condition, message):
    if not condition:
        raise ValueError(message)


def digest(data):
    return hashlib.sha256(data).hexdigest()


def measure(metrics, stage, command, cwd, env, expected=0):
    require(shutil.disk_usage(cwd).free >= 8 * 2**30, "less than 8 GiB free")
    print(stage, file=sys.stderr, flush=True)
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        start = time.monotonic_ns()
        with subprocess.Popen(command, cwd=cwd, env=env, stdout=out, stderr=err) as p:
            _, status, usage = os.wait4(p.pid, 0)
            p.returncode = os.waitstatus_to_exitcode(status)
        metrics[stage] = {
            "exit": p.returncode,
            "wall_ms": round((time.monotonic_ns() - start) / 10**6, 3),
            "max_rss_bytes": usage.ru_maxrss * (1 if sys.platform == "darwin" else 1024),
        }
        out.seek(0)
        err.seek(0)
        stdout, stderr = out.read().decode(), err.read().decode()
    if p.returncode != expected:
        print(stderr[-2000:], stdout[-2000:], file=sys.stderr)
        raise ValueError(f"{stage} exited {p.returncode}, expected {expected}")
    return stdout, stderr


def unpack(root, metrics, env):
    archive = root / "source.crate"
    measure(metrics, "download", [
        "curl", "-fsSL", "--max-time", "60", "--retry", "2", URL, "-o", archive
    ], root, env)
    require(digest(archive.read_bytes()) == SHA256, "unexpected crate")
    with tarfile.open(archive) as source:
        source.extractall(root, filter="data")
    crate = root / CRATE
    vcs = json.loads((crate / ".cargo_vcs_info.json").read_bytes())
    require(vcs == {"git": {"sha1": REVISION}, "path_in_vcs": ""}, "unexpected revision")
    return crate


def baseline(root, env):
    metrics = {}
    start = time.monotonic_ns()
    crate = unpack(root, metrics, env)
    host = re.search(r"^host: (.+)$", subprocess.check_output(
        ["rustc", "-vV"], text=True
    ), re.M)[1]
    measure(metrics, "fetch", ["cargo", "fetch", "--locked", "--target", host], crate, env)
    setup = round((time.monotonic_ns() - start) / 10**6, 3)
    for stage in ("cold_build", "warm_build"):
        measure(metrics, stage, [*CARGO, "--no-run"], crate, env)
    stdout, stderr = measure(
        metrics, "original", [*CARGO, "--", "--test-threads=1"], crate, env
    )
    targets = re.findall(r"Running (?:unittests )?(\S+\.rs) \(", stderr)
    counts = re.findall(
        r"^test result: ok\. (\d+) passed; (\d+) failed; (\d+) ignored; "
        r"(\d+) measured; (\d+) filtered out;", stdout, re.M
    )
    require(len(targets) == len(counts) == 11, "expected library and ten integrations")
    suites = {}
    for name, values in zip(targets, counts, strict=True):
        passed, failed, ignored, measured, filtered = map(int, values)
        require(failed == measured == filtered == 0, f"incomplete suite {name}")
        suites[name] = {"passed": passed, "failed": failed, "ignored": ignored}
    files = sorted(crate.rglob("*.rs"))
    return crate, {
        "host": host,
        "setup_ms": setup,
        "rust_files": len(files),
        "rust_lines": sum(len(f.read_bytes().splitlines()) for f in files),
        "suites": suites,
        "metrics": metrics,
    }


def environment(root):
    return dict(os.environ, CARGO_HOME=str(root / "cargo"), CARGO_TARGET_DIR=str(root / "target"),
                CARGO_PROFILE_DEV_DEBUG="0", CARGO_PROFILE_TEST_DEBUG="0",
                CARGO_PROFILE_DEV_STRIP="none", CARGO_PROFILE_TEST_STRIP="none",
                CARGO_INCREMENTAL="0", CARGO_BUILD_JOBS="2", CARGO_TERM_COLOR="never",
                TMPDIR=str(root))


if __name__ == "__main__":
    with tempfile.TemporaryDirectory(prefix="project-") as tmp:
        directory = Path(tmp).resolve()
        _, result = baseline(directory, environment(directory))
        print(json.dumps(result, indent=2))
