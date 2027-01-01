"""Time a cold installation and two freshly checked subjects on an isolated runner."""

from contextlib import contextmanager
import hashlib
import json
import os
from pathlib import Path
import platform
import runpy
import subprocess
import sys
import time

ROOT = Path(__file__).resolve().parents[2]
HOSTS = {("Linux", "x86_64"): "x86_64-unknown-linux-gnu",
         ("Linux", "aarch64"): "aarch64-unknown-linux-gnu",
         ("Darwin", "arm64"): "aarch64-apple-darwin"}
STABLE = "1.100.1"
NIGHTLY = "nightly-2026-11-25"
LEAN = "leanprover/lean4:v4.36.0"


def capture(*args):
    return subprocess.check_output(args, text=True).strip()


def linux_rx(text):
    interfaces = {}
    for line in text.splitlines()[2:]:
        name, fields = line.split(":", 1)
        if name.strip() != "lo":
            interfaces[name.strip()] = int(fields.split()[0])
    return interfaces


def darwin_rx(text):
    # Read only the link row. IPv4 and IPv6 rows repeat the counters.
    interfaces = {}
    for line in text.splitlines()[1:]:
        fields = line.split()
        if len(fields) >= 10 and fields[2].startswith("<Link#") and fields[0] != "lo0":
            interfaces[fields[0].rstrip("*")] = int(fields[-5])
    return interfaces


def network():
    if platform.system() == "Darwin":
        return darwin_rx(capture("/usr/sbin/netstat", "-ibn"))
    return linux_rx(Path("/proc/net/dev").read_text())


def received(before, after):
    if not before or before.keys() != after.keys() or any(after[k] < v for k, v in before.items()):
        raise ValueError("missing, changed or reset network counters")
    return sum(after.values()) - sum(before.values())


def allocated(path):
    return int(capture("du", "-sk", path).split()[0]) * 1024


@contextmanager
def phase(base, record, name):
    if name in record:
        raise ValueError("repeated measurement")
    size = allocated(base)
    start_net = network()
    start = time.monotonic_ns()
    yield
    elapsed = time.monotonic_ns() - start
    transfer = received(start_net, network())
    row = dict(ms=round(elapsed / 1_000_000), received_bytes=transfer,
               before_bytes=size, after_bytes=allocated(base))
    record[name] = row
    print("phase", name, row, flush=True)


def run(*args):
    subprocess.run(args, check=True)


def digest(path):
    return hashlib.sha256(path.read_bytes()).hexdigest()


def versions():
    def commit(channel):
        info = capture("rustup", "run", channel, "rustc", "-vV")
        return next(line.split()[-1] for line in info.splitlines() if line.startswith("commit-hash:"))
    return dict(rust=commit(STABLE), nightly=commit(NIGHTLY),
                lean=capture("lean", "--githash"),
                hax=next(line[7:] for line in capture("cargo", "hax", "--version").splitlines()
                         if line.startswith("commit=")),
                manifest=digest(ROOT / "lean/lake-manifest.json"), lock=digest(ROOT / "Cargo.lock"))


def measure(base, trial):
    host = HOSTS[platform.system(), platform.machine()]
    revision = capture("git", "rev-parse", "HEAD")
    if capture("git", "status", "--porcelain"):
        raise ValueError("measure a clean checkout")
    if trial not in ("1", "2"):
        raise ValueError("expected trial 1 or 2")
    cache = runpy.run_path(str(ROOT / "ci/cache.py"))
    base.mkdir(mode=0o700)
    for name, folder in (("CARGO_HOME", "cargo"), ("CARGO_TARGET_DIR", "target"),
                         ("ELAN_HOME", "elan"), ("LAKE_CACHE_DIR", "lake"),
                         ("RUSTUP_HOME", "rustup"), ("XDG_CACHE_HOME", "cache")):
        os.environ[name] = str(base / folder)
    os.environ.update(RUSTUP_TOOLCHAIN=STABLE, ELAN_TOOLCHAIN=LEAN, LAKE_ARTIFACT_CACHE="false",
                      VERIFICABLE_INCREMENTAL="off", GIT_TERMINAL_PROMPT="0")
    os.environ.pop("VERIFICABLE_HAX_ARCHIVE", None)
    rows = {}
    with phase(base, rows, "rust"):
        for version, components in [(STABLE, []), (NIGHTLY, ["--component", "rustc-dev,rust-src,llvm-tools"])]:
            run("rustup", "toolchain", "install", version, "--no-self-update", "--profile", "minimal",
                *components)
        sysroot = Path(capture("rustup", "run", STABLE, "rustc", "--print", "sysroot"))
        os.environ["PATH"] = os.pathsep.join(map(str, [base / "install/bin", base / "bin",
                                                       base / "elan/bin", sysroot / "bin", os.environ["PATH"]]))
        for version in [STABLE, NIGHTLY]:
            if f"host: {host}" not in capture("rustup", "run", version, "rustc", "-vV").splitlines():
                raise ValueError("unexpected Rust host")
    with phase(base, rows, "proof_tools"):
        run("bash", "benchmarks/setup/proof_tools.sh", host, base)
        pins = versions()
    with phase(base, rows, "cli"):
        run("cargo", "install", "--locked", "--path", ".", "--root", base / "install")
        cli = capture("cargo", "verificable", "--version")
    graph = base / "cache/verificable"
    if graph.exists():
        raise ValueError("expected an empty dependency graph")
    snapshots, verdicts = [], []
    for label in ("good", "warm"):
        with phase(base, rows, label):
            workspace, output = cache["run"](label, parent=base)
        snapshots.append(cache["snapshot"](workspace, graph))
        verdicts.append(output)
    if snapshots[0] != snapshots[1] or verdicts[0] != verdicts[1]:
        raise ValueError("common objects or proof results changed")
    for label in ("good", "warm"):
        cache["check_private"](base / label)
        cache["check_evidence"](base / label)
    if "miri" in capture("rustup", "component", "list", "--toolchain", NIGHTLY, "--installed"):
        raise ValueError("the proof-only installation already includes Miri")
    with phase(base, rows, "miri"):
        run("rustup", "component", "add", "--toolchain", NIGHTLY, "miri")
    result = dict(schema=1, host=host, trial=int(trial), cli=cli, revision=revision, pins=pins, phases=rows,
                  packet=digest(ROOT / "cases/packet.rs"), run=os.environ.get("GITHUB_RUN_ID"),
                  attempt=os.environ.get("GITHUB_RUN_ATTEMPT"))
    print("SETUP_TRIAL", json.dumps(result, sort_keys=True), flush=True)
    # Keep release test compilation and lock acquisition outside all six
    # stages. The probe needs this exact XDG_CACHE_HOME and warm subject.
    log = capture(sys.executable, "-B", "ci/closure.py", base / "warm", "--trials", "3")
    lines, _, last = log.rpartition("\n")
    print(lines, flush=True)
    closure = json.loads(last)
    if closure["source"] != revision or closure["source_modified"] or closure["trials"] != 3:
        raise ValueError("closure probe used a different checkout or trial count")
    print("SETUP_CLOSURE", json.dumps(dict(host=host, trial=int(trial), **closure),
                                     sort_keys=True), flush=True)


if __name__ == "__main__":
    os.chdir(ROOT)
    measure(Path(sys.argv[1]).resolve(), sys.argv[2])
