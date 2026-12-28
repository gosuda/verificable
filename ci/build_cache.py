"""Share compiled crates.io dependencies between trusted runs. Nothing else.

python3 ci/build_cache.py key               print the platform part of the key
python3 ci/build_cache.py restore true|false  unpack if a saved entry was found
python3 ci/build_cache.py save              pack the units this job used

The Cargo fork builds registry crates in CARGO_HOME/targets/shared-deps, one
directory per crate, features, profile, flags, compiler and dependency graph.
Workspace crates and incremental data live elsewhere and are never saved.
"""
import hashlib
import os
import platform
import re
import shutil
import subprocess
import sys
import tarfile
import tomllib
from pathlib import Path

from install_cargo import TOOLCHAIN, VERSION

REGISTRY = "registry+https://github.com/rust-lang/crates.io-index"
UNIT = re.compile(r"((?:debug|release)/build/([A-Za-z0-9_-]+)/[0-9a-f]{16})(?:/.+)?")
LAST_USE = ".cargo-last-use"


def locked_names():
    # Verificable and the generated subject crate have no registry source.
    return {package["name"] for lock in ("Cargo.lock", "lean/input.lock")
            for package in tomllib.loads(Path(lock).read_text(encoding="utf-8"))["package"]
            if package.get("source") == REGISTRY}


def digest(path):
    with path.open("rb") as data:
        return hashlib.file_digest(data, "sha256").hexdigest()


def paths(temp):
    store = temp / "verificable-builds"
    return store / "units.tar", store / "units.sha256", temp / "verificable-builds-started"


def save(temp, shared, names):
    archive, record, started = paths(temp)
    if archive.parent.exists() or not started.is_file():
        print("Skipping save. Expected one completed restore step and no saved directory.")
        return False
    since = started.stat().st_mtime_ns
    units = []
    for unit in sorted(shared.glob("*/build/*/*")):
        match = UNIT.fullmatch(unit.relative_to(shared).as_posix())
        used = unit / LAST_USE
        # Drop units that only an earlier run needed, so entries do not grow.
        if (match and match[2] in names and used.is_file() and used.stat().st_mtime_ns > since
                and all(p.is_dir() or p.is_file() for p in unit.rglob("*"))
                and not any(p.is_symlink() for p in (unit, *unit.rglob("*")))):
            units.append(unit)
    if not units:
        print("No compiled dependencies to save.")
        return False
    archive.parent.mkdir()
    with tarfile.open(archive, "w", dereference=True) as package:
        for unit in units:
            package.add(unit, unit.relative_to(shared).as_posix())
    record.write_text(digest(archive))
    print(f"Staged compiled dependencies: units={len(units)} bytes={archive.stat().st_size}")
    return True


def restore(temp, shared, names, *, found):
    archive, record, started = paths(temp)
    started.touch()
    if not found:
        print("No saved dependency builds. Compiling normally.")
        return False
    unpacked = temp / "verificable-builds-unpacked"
    try:
        if shared.exists():
            raise ValueError("this job already compiled dependencies")
        if digest(archive) != record.read_text():
            raise ValueError("checksum mismatch")
        with tarfile.open(archive) as package:
            members = []
            for member in package:
                match = UNIT.fullmatch(member.name)
                if (not match or ".." in member.name.split("/")
                        or not (member.isdir() or member.isfile())):
                    raise ValueError(f"unexpected entry {member.name}")
                if match[2] in names:
                    members.append(member)
            package.extractall(unpacked, members, filter="data")
        units = list(unpacked.glob("*/build/*/*"))
        if not units:
            raise ValueError("no usable units")
        # Keep Cargo's collector away until the job had a chance to use them.
        # Cargo touches this file again on use, which is how save finds them.
        now = started.stat().st_mtime_ns
        for unit in units:
            (unit / LAST_USE).touch()
            os.utime(unit / LAST_USE, ns=(now, now))
        shared.parent.mkdir(parents=True, exist_ok=True)
        unpacked.rename(shared)
    except (OSError, ValueError, tarfile.TarError) as error:
        print(f"Ignoring unusable dependency builds. Compiling normally. ({error})")
        shutil.rmtree(unpacked, ignore_errors=True)
        return False
    finally:
        # Never upload a restored directory again, whatever its state.
        shutil.rmtree(archive.parent, ignore_errors=True)
    print(f"Restored compiled dependencies: units={len(units)}")
    return True


def key(shared):
    # Cargo's own fingerprints cover the compiler, flags, features and profile.
    # They do not cover the C toolchain or system libraries of the runner image.
    image = [os.environ.get("ImageOS", ""), os.environ.get("ImageVersion", ""),
             platform.platform(), str(shared)]
    if shutil.which("cc"):
        image.append(subprocess.check_output(["cc", "--version"], text=True))
    host = hashlib.sha256("\0".join(image).encode()).hexdigest()[:16]
    return (f"verificable-rust-deps-v1-{os.environ['RUNNER_OS']}-{os.environ['RUNNER_ARCH']}"
            f"-{host}-cargo{VERSION}-rust{TOOLCHAIN}-")


if __name__ == "__main__":
    runner = Path(os.environ["RUNNER_TEMP"]).resolve(strict=True)
    builds = Path(os.environ["CARGO_HOME"]).resolve() / "targets/shared-deps"
    if not builds.is_relative_to(runner):
        sys.exit("expected a job-local CARGO_HOME")
    operation, *rest = sys.argv[1:]
    if operation == "restore":
        restore(runner, builds, locked_names(), found=rest == ["true"])
    else:
        if operation == "key":
            result = f"prefix={key(builds)}"
            print(result)
        elif save(runner, builds, locked_names()):
            result = "ready=true"
        else:
            sys.exit()
        with open(os.environ["GITHUB_OUTPUT"], "a", encoding="utf-8") as output:
            print(result, file=output)
