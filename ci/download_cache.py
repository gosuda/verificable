"""Stage only public downloads. Keep Cargo, Lake and proof workspaces job-local."""
import hashlib
import json
import os
import re
import sys
import tomllib
from pathlib import Path


REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
ARCHIVES = Path("cargo/registry/cache/index.crates.io-1949cf8c6b5b557f")
HAX = "cargo-hax.tar.zst"


def locked_crates():
    crates = {}
    for lock in ("Cargo.lock", "lean/input.lock"):
        for package in tomllib.loads(Path(lock).read_text())["package"]:
            if package.get("source") == REGISTRY:
                name = f"{package['name']}-{package['version']}.crate"
                if Path(name).name != name:
                    raise ValueError("invalid archive name in lockfile")
                crates[name] = package["checksum"]
    return crates


def transfer(temp, mathlib, crates, *, save):
    staging = temp / "verificable-downloads"
    # Always assemble a new directory from the allowlist. Never publish an
    # extracted cache, even if the service returned an inexact match.
    if save:
        try:
            staging.mkdir()
        except FileExistsError:
            print("Skipping save. The download directory already exists.")
            return False
    elif staging.is_symlink() or not staging.is_dir():
        print("No usable dependency downloads. Fetching normally.")
        return False
    counts = {}

    def copy(kind, live, cached, checksum=None):
        source, dest = (live, cached) if save else (cached, live)
        if (not source.is_file() or source.resolve() != source or dest.exists()
                or dest.is_symlink() or dest.resolve() != dest
                or not source.is_relative_to(temp) or not dest.is_relative_to(temp)):
            return None
        data = source.read_bytes()
        digest = hashlib.sha256(data).hexdigest()
        if not data or (checksum is not None and digest != checksum):
            print(f"Ignoring damaged {kind} download: {source.name}")
            return None
        dest.parent.mkdir(parents=True, exist_ok=True)
        with dest.open("xb") as output:
            output.write(data)
        n, size = counts.get(kind, (0, 0))
        counts[kind] = (n + 1, size + len(data))
        return digest

    for name, checksum in crates.items():
        copy("crates", temp / ARCHIVES / name, staging / "crates" / name, checksum)

    if mathlib is not None:
        # The installer independently checks the pinned host digest before extraction.
        copy("hax", temp / HAX, staging / HAX)
        directory = staging / "mathlib"
        manifest = staging / "mathlib.sha256.json"
        hashes = {}
        if not save and manifest.is_file() and not manifest.is_symlink():
            try:
                contents = json.loads(manifest.read_bytes())
                if isinstance(contents, dict):
                    hashes = contents
            except (ValueError, RecursionError):
                print("Ignoring damaged Mathlib download checksums")
        # Enumerate files, never construct a path from a manifest entry.
        for entry in (mathlib if save else directory).glob("*.ltar"):
            name = entry.name
            if not re.fullmatch(r"[0-9a-f]{16}\.ltar", name):
                continue
            expected = None if save else hashes.get(name, "")
            if not save and not isinstance(expected, str):
                continue
            digest = copy("mathlib", mathlib / name, directory / name, expected)
            if save and digest:
                hashes[name] = digest
        if save:
            manifest.write_text(json.dumps(hashes, sort_keys=True))

    for kind in ("crates", "hax", "mathlib"):
        n, size = counts.get(kind, (0, 0))
        print(f"{'Staged' if save else 'Restored'} {kind}: files={n} bytes={size}")
    return bool(counts)


if __name__ == "__main__":
    operation, hit = sys.argv[1:]
    if operation == "restore" and hit != "true":
        print("No exact dependency cache hit. Fetching normally.")
    else:
        runner = Path(os.environ["RUNNER_TEMP"])
        lean = None
        root = runner.resolve(strict=True)
        if os.environ["RUNNER_OS"] != "Windows":
            lean = root / Path(os.environ["XDG_CACHE_HOME"]).relative_to(runner) / "mathlib"
        ready = transfer(root, lean, locked_crates(), save=operation == "save")
        if ready and operation == "save" and "GITHUB_OUTPUT" in os.environ:
            with open(os.environ["GITHUB_OUTPUT"], "a") as output:
                print("ready=true", file=output)
