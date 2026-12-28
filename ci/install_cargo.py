"""Run this job's builds with a pinned release of https://github.com/huacnlee/cargo.

python3 ci/install_cargo.py          verify, unpack and put it first on PATH
python3 ci/install_cargo.py --check  fail if later steps would run another Cargo

The binary has its own directory outside CARGO_HOME/bin. The rustup proxies stay
untouched, and the fork's self-update only acts on a copy in CARGO_HOME/bin.
"""
import hashlib
import os
import platform
import shutil
import subprocess
import sys
import tarfile
import tempfile
import zipfile
from pathlib import Path

VERSION = "0.103.0-6"
TOOLCHAIN = "1.100.1"
BANNER = f"(huacnlee/cargo {VERSION}, https://huacnlee.github.io/cargo/)"
RELEASE = f"https://github.com/huacnlee/cargo/releases/download/v{VERSION}"
# Published release digests. Update them together with VERSION.
ARCHIVES = {
    ("Linux", "x86_64"): (
        "x86_64-unknown-linux-gnu.tar.gz",
        "f372e8a1bc0b8d2839c3c3f43684de81d153ee3c33952767cb12abe127fe06ec"),
    ("Linux", "aarch64"): (
        "aarch64-unknown-linux-gnu.tar.gz",
        "2b3d75ad820ff5968b0a817e7973ab2d94338662b6231d1746abf0edb4d53766"),
    ("Darwin", "arm64"): (
        "aarch64-apple-darwin.tar.gz",
        "b3770f5ae0032577c6e66fb33902a81a467628c81a53099709d48daea47fe71a"),
    ("Windows", "AMD64"): (
        "x86_64-pc-windows-msvc.zip",
        "e96d8cd6e8a645958285b177d366fc4d23904552387fa59f13eb9e7da36509fd"),
}
# Keep this exact release for the whole job. Build this repository's crates in
# one directory per target. By default the fork uses one per file content and
# deletes the previous executable, which tests/pinning.rs runs again.
SETTINGS = {"CARGO_FORK_AUTO_UPDATE": "0", "CARGO_SHARE_WORKSPACE_UNITS": "0"}


def executable(temp):
    return temp / "cargo-fork" / ("cargo.exe" if os.name == "nt" else "cargo")


def unpack(archive, digest, dest):
    """Write the single Cargo binary from a verified archive to a new directory."""
    data = archive.read_bytes()
    actual = hashlib.sha256(data).hexdigest()
    if actual != digest:
        raise ValueError(f"checksum mismatch for {archive.name}: expected {digest}, got {actual}")
    # Read the one expected member. Never extract archive paths.
    if archive.suffix == ".zip":
        with zipfile.ZipFile(archive) as package:
            only = package.namelist() == ["cargo.exe"]
            binary = package.read("cargo.exe") if only else None
    else:
        with tarfile.open(archive, "r:gz") as package:
            members = package.getmembers()
            only = len(members) == 1 and members[0].name == "cargo" and members[0].isfile()
            binary = package.extractfile(members[0]).read() if only else None
    if not binary:
        raise ValueError(f"expected only the Cargo binary in {archive.name}")
    dest.parent.mkdir()
    dest.write_bytes(binary)
    dest.chmod(0o755)


def require_fork(command, **options):
    result = subprocess.run(command, stdout=subprocess.PIPE, text=True, check=True, **options)
    print(f"{' '.join(map(str, command[:4]))}: {result.stdout.strip()}", flush=True)
    if not result.stdout.strip().endswith(BANNER):
        raise ValueError(f"expected Cargo {BANNER}")


def install(temp):
    host = platform.system(), platform.machine()
    if host not in ARCHIVES:
        raise ValueError(f"no pinned Cargo for {host}")
    suffix, digest = ARCHIVES[host]
    name = f"cargo-{VERSION}-{suffix}"
    dest = executable(temp)
    with tempfile.TemporaryDirectory(dir=temp) as scratch:
        archive = Path(scratch) / name
        subprocess.run(["curl", "-fsSL", "--proto", "=https", "--retry", "3",
                        f"{RELEASE}/{name}", "-o", str(archive)], check=True)
        unpack(archive, digest, dest)
    require_fork([dest, "--version"], env={**os.environ, **SETTINGS})
    for variable, line in (("GITHUB_PATH", str(dest.parent)),
                           *(("GITHUB_ENV", f"{key}={value}") for key, value in SETTINGS.items())):
        with open(os.environ[variable], "a", encoding="utf-8") as output:
            print(line, file=output)


def check(temp):
    found = shutil.which("cargo")
    if not found or not os.path.samefile(found, executable(temp)):
        raise ValueError(f"PATH selects {found} instead of the pinned Cargo")
    for name, value in SETTINGS.items():
        if os.environ.get(name) != value:
            raise ValueError(f"expected {name}={value}")
    toolchain = os.environ.get("RUSTUP_TOOLCHAIN") or TOOLCHAIN
    require_fork(["cargo", "--version"])
    require_fork(["cargo", f"+{toolchain}", "--version"])
    # rustup changes PATH for its children. Cargo must still resolve to the fork
    # when a tool started by rustup, such as Clippy, looks it up by name.
    child = "import subprocess; subprocess.run(['cargo', '--version'], check=True)"
    require_fork(["rustup", "run", toolchain, sys.executable, "-I", "-c", child])


if __name__ == "__main__":
    if sys.argv[1:] not in ([], ["--check"]):
        sys.exit(__doc__)
    runner = Path(os.environ["RUNNER_TEMP"])
    try:
        (check if sys.argv[1:] else install)(runner)
    except (OSError, ValueError, tarfile.TarError, zipfile.BadZipFile,
            subprocess.CalledProcessError) as error:
        sys.exit(f"Cannot use the pinned Cargo: {error}")
