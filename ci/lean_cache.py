"""Seed a disposable CI runner with checked, common Lean build products.

The checkout, cache service and main repository are trusted. The archive
contains no Git data. Recreate the two pinned source trees first and let Lake
check its own traces. Mathlib still comes from its upstream cache.
"""
import hashlib
import json
import os
from pathlib import Path
import platform
import re
import subprocess
import sys
import tempfile
import time

import lean_objects

REPO = Path(__file__).resolve().parents[1]
UPSTREAMS = {
    "hax": "https://github.com/cryspen/hax-lean",
    "aeneas": "https://github.com/pereq-dev/aeneas",
}
KEY_FILES = (
    "lean/lake-manifest.json", "lean/mathlib-modules", "lean/input.toml", "lean/input.lock",
    "src/project.rs", "src/project/tactics.rs", "ci/tools.sh", "ci/arm/tools.sh",
    "ci/install-hax.sh", "ci/lean_cache.py", "ci/lean_objects.py",
    ".github/actions/lean-cache/action.yml",
)


def cache_key(repo=REPO):
    # Include the selectors that change the graph, not the subject being proved.
    traits = [platform.system(), platform.machine(), "CI" in os.environ,
              os.getenv("ImageOS"), os.getenv("RUNNER_OS"), os.getenv("RUNNER_ARCH")]
    digest = hashlib.sha256(json.dumps(traits).encode())
    tactics = sorted((repo / "lean/Vermilion").rglob("*.lean"))
    if not tactics:
        raise ValueError("missing tactic sources")
    for path in [*(repo / p for p in KEY_FILES), *tactics]:
        digest.update(path.relative_to(repo).as_posix().encode() + b"\0")
        digest.update(hashlib.sha256(path.read_bytes()).digest())
    return "verificable-lean-v1-" + digest.hexdigest()


def pins(repo=REPO):
    found = {}
    manifest = json.loads((repo / "lean/lake-manifest.json").read_bytes())
    for package in manifest["packages"]:
        name = package["name"]
        if name not in UPSTREAMS:
            continue
        if (name in found or package["type"] != "git" or package["url"] != UPSTREAMS[name]
                or not re.fullmatch("[0-9a-f]{40}", package["rev"])):
            raise ValueError("unexpected Lean dependency pin")
        found[name] = package["rev"]
    if found.keys() != UPSTREAMS.keys():
        raise ValueError("missing Lean dependency pin")
    return found


def checkout(root, name, rev):
    """Fetch only pinned public source. Never execute commands from the archive."""
    dest = root / name
    dest.mkdir(mode=0o700)
    git = ["git", "-c", "core.hooksPath=/dev/null", "-c", "credential.helper="]
    env = {k: v for k, v in os.environ.items() if not k.startswith("GIT_")}
    env.update(GIT_CONFIG_NOSYSTEM="1", GIT_CONFIG_GLOBAL="/dev/null", GIT_TERMINAL_PROMPT="0")

    def run(*args):
        return subprocess.check_output(
            [*git, *args], cwd=dest, env=env, text=True,
            stderr=subprocess.DEVNULL, timeout=45,
        ).strip()

    run("init", "--quiet")
    run("remote", "add", "origin", UPSTREAMS[name])
    run("fetch", "--quiet", "--no-tags", "--depth=1", "origin", rev)
    run("checkout", "--quiet", "--detach", "FETCH_HEAD")
    if run("rev-parse", "HEAD") != rev:
        raise ValueError("unexpected dependency checkout")


def seed(stage, cache, key):
    if cache.exists() or cache.is_symlink():
        raise ValueError("expected a fresh Verificable cache")
    graph_name = lean_objects.graph_name(stage, key)
    cache.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(dir=cache.parent, prefix="seed-") as tmp:
        candidate = Path(tmp) / "verificable"
        candidate.mkdir(mode=0o700)
        graph = candidate / graph_name
        graph.mkdir(mode=0o700)
        packages = graph / "packages"
        packages.mkdir(mode=0o700)
        for name, rev in pins().items():
            checkout(packages, name, rev)
        count = lean_objects.restore(stage, graph, key)
        if count < 1:
            raise ValueError("empty cache entry")
        # No partially populated graph can be selected by the CLI.
        candidate.rename(cache)
    return count


def stage_builds(stage, cache, key):
    graphs = list(cache.glob("lake-v1-*"))
    if len(graphs) != 1 or cache.is_symlink():
        raise ValueError("expected one completed dependency graph")
    return lean_objects.save(graphs[0], stage, key)


def output(name, value):
    with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as out:
        print(f"{name}={value}", file=out)


def main(mode):
    key = cache_key()
    if mode == "key":
        output("key", key)
        output("start", time.time_ns())
        return
    if mode not in ("save", "restore") or os.environ["KEY"] != key:
        raise ValueError("unexpected cache operation or key")
    if os.getenv("REGISTRY") != "false":
        raise ValueError("registry verification must use a fresh runner")
    runner = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
    xdg = Path(os.environ["XDG_CACHE_HOME"])
    if not xdg.is_absolute() or not xdg.resolve().is_relative_to(runner):
        raise ValueError("expected a job-local cache")
    stage = runner / "verificable-lean-objects"
    cache = xdg / "verificable"
    if mode == "save" and (os.getenv("GITHUB_EVENT_NAME") != "push"
                           or os.getenv("GITHUB_REF") != "refs/heads/main"):
        raise ValueError("only a main push can produce a shared cache")
    start = time.monotonic()
    try:
        count = (seed if mode == "restore" else stage_builds)(stage, cache, key)
    except (ValueError, OSError, KeyError, subprocess.SubprocessError) as error:
        # Optional caching never changes a proof outcome. Do not print archive data.
        print(f"Lean cache {mode} skipped ({type(error).__name__}).")
        output("ready", "false")
        return
    print(f"Lean cache {mode}: {count} files in {time.monotonic() - start:.2f} s.")
    if mode == "restore":
        elapsed = (time.time_ns() - int(os.environ["START"])) / 1e9
        print(f"Lean dependencies restored including cache transfer and checkouts in {elapsed:.2f} s.")
    output("ready", "true")


if __name__ == "__main__":
    main(sys.argv[1])
