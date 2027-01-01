"""Run with the pinned fork, cargo-verificable and cargo-mutants 27.1.0 on PATH."""
import json
import os
from pathlib import Path
import runpy
import subprocess
import tempfile

# Share the pin even under python -I, which excludes the script directory.
installer = runpy.run_path(str(Path(__file__).with_name("install_cargo.py")))


def snapshot(directory):
    # A regression can leave gigabytes of artifacts. Never read them or
    # follow a link into another cache just to report an unexpected change.
    entries = {}
    for path in [directory, *directory.rglob("*")]:
        info = path.lstat()
        entries[path.relative_to(directory)] = (
            info.st_mode, info.st_ino, info.st_mtime_ns, info.st_size)
    return entries


def check(root):
    # Use a throwaway home even for a broken build. The fork can remove
    # old projects from its cache as a side effect of building a new one.
    home = root / "home"
    cargo = home / ".cargo"
    targets = cargo / "targets"
    existing = targets / "previous-build"
    existing.mkdir(parents=True)
    (existing / "keep").write_bytes(b"unrelated")
    tmp = root / "tmp"
    tmp.mkdir()
    project = root / "project"
    (project / "src").mkdir(parents=True)
    caller = project / "target"
    caller.mkdir()
    (caller / "keep").write_bytes(b"original")
    env = dict(os.environ, **installer["SETTINGS"])
    env.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    env.setdefault("RUSTUP_TOOLCHAIN", installer["TOOLCHAIN"])
    env.update(HOME=str(home), USERPROFILE=str(home), CARGO_HOME=str(cargo),
               TMPDIR=str(tmp), TEMP=str(tmp), TMP=str(tmp), CARGO_NET_OFFLINE="true",
               CARGO_TARGET_DIR=str(caller), CARGO_BUILD_TARGET_DIR=str(caller),
               CARGO_BUILD_BUILD_DIR=str(caller), EXPECTED_TEMP=str(tmp),
               VERIFICABLE_INCREMENTAL="off", RUSTUP_AUTO_INSTALL="0")
    env.pop("CARGO", None)
    installer["require_fork"](["cargo", "--version"], env=env, cwd=project)
    expected = subprocess.check_output(
        ["rustup", "which", "cargo"], env=env, cwd=project, text=True).strip()
    env["VERIFICABLE_TEST_ENV"] = "EXPECTED_CARGO,EXPECTED_TEMP"
    env["EXPECTED_CARGO"] = expected
    (project / "Cargo.toml").write_text(
        '[package]\nname="shop"\nversion="0.1.0"\nedition="2021"\n[workspace]\n',
        encoding="utf-8")
    (project / "Cargo.lock").write_text(
        'version = 4\n\n[[package]]\nname = "shop"\nversion = "0.1.0"\n',
        encoding="utf-8")
    (project / "src/lib.rs").write_text("""
pub fn load() -> Result<u8, &'static str> { Ok(42) }

#[test]
fn lookup() {
    use std::{env, path::PathBuf};
    let path = |key| PathBuf::from(env::var_os(key).unwrap());
    assert_eq!(path("CARGO").canonicalize().unwrap(),
               path("EXPECTED_CARGO").canonicalize().unwrap());
    let target = path("CARGO_TARGET_DIR").canonicalize().unwrap();
    assert!(target.starts_with(path("EXPECTED_TEMP").canonicalize().unwrap()));
    for key in ["CARGO_BUILD_TARGET_DIR", "CARGO_BUILD_BUILD_DIR"] {
        assert_eq!(path(key).canonicalize().unwrap(), target);
    }
    assert!(env::current_exe().unwrap().canonicalize().unwrap().starts_with(&target));
    assert_eq!(load(), Ok(42));
}
""", encoding="utf-8")

    cache = snapshot(targets)
    source = snapshot(project)
    for args, code, outcome in [
        (["fault", "--run", "--action", "fail"], 7, "failed"),
        (["mutate", "--limit", "1"], 0, "caught"),
    ]:
        result = subprocess.run(["cargo", "verificable", *args, "--lib", "--json"],
                                env=env, cwd=project, capture_output=True, text=True, timeout=180)
        if snapshot(targets) != cache or (existing / "keep").read_bytes() != b"unrelated":
            raise RuntimeError(f"{args} changed the shared Cargo targets")
        if (snapshot(project) != source or (caller / "keep").read_bytes() != b"original"
                or any(tmp.iterdir())):
            raise RuntimeError(f"{args} changed the project or left a test copy")
        if result.returncode != code:
            raise RuntimeError(f"{args} exited {result.returncode}: {result.stdout} {result.stderr}")
        report = json.loads(result.stdout)
        if report["exit_code"] != code or report["summary"][outcome] != 1:
            raise RuntimeError(f"missing repeated {outcome} test: {report}")
        print(f"{args[0]} confirmed one {outcome} result and left the cache unchanged")


if __name__ == "__main__":
    # Keep the parent private too, including on Linux with a shared /tmp.
    with tempfile.TemporaryDirectory(dir=Path.home()) as directory:
        check(Path(directory).resolve())
