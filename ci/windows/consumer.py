"""Exercise the installed MSVC CLI and independent Cargo consumers on Windows."""
import hashlib
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tomllib


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def cargo(*args, expected=0):
    command = ["cargo", *map(str, args)]
    print("+", subprocess.list2cmdline(command), flush=True)
    result = subprocess.run(command, capture_output=True, text=True, encoding="utf-8")
    print(result.stdout, end="")
    print(result.stderr, end="")
    check(result.returncode == expected, f"expected exit {expected}, got {result.returncode}")
    if expected:
        print(f"Observed expected exit {expected}")
    return result.stdout, result.stderr


version = "0.7.0"
name = f"verificable-{version}"
registry = os.environ["REGISTRY"]
check(registry in ("true", "false"), "registry must be a boolean")
crates_io = "registry+https://github.com/rust-lang/crates.io-index"
archive = Path.cwd() / "target" / "package" / f"{name}.crate"
temp = Path(os.environ["RUNNER_TEMP"])
consumer = temp / "consumer"  # README examples extracted by ci/package.py
install = temp / "CLI install"
package = temp / "archive" / name
os.chdir(consumer)
if registry == "true":
    # Users run the Cargo that ships with Rust, so take the fork off PATH.
    os.environ["PATH"] = os.pathsep.join(
        entry for entry in os.environ["PATH"].split(os.pathsep) if Path(entry) != temp / "cargo-fork")
    print("Published crate checks run", shutil.which("cargo"))
    out, _ = cargo("--version")
    check(out.strip() == "cargo 1.100.1 (3acc79c0c 2026-11-05)", "expected the official Cargo 1.100.1")
    cargo("install", "--locked", "--root", install, "--registry", "crates-io",
          "--version", f"={version}", "verificable")
    dependency = [f"verificable@={version}"]
else:
    # ci/package.py already verified the member list, Git revision and source bytes.
    with tarfile.open(archive, "r:gz") as crate:
        crate.extractall(package.parent, filter="data")
    cargo("install", "--locked", "--root", install, "--path", package)
    dependency = ["--path", package]

exe = install / "bin" / "cargo-verificable.exe"
os.environ["PATH"] = str(exe.parent) + os.pathsep + os.environ["PATH"]
check(exe.is_file() and Path(shutil.which("cargo-verificable") or "") == exe, "wrong CLI executable")
out, _ = cargo("verificable", "--version")
check(out.strip() == f"verificable {version}", "wrong CLI version")

out, _ = cargo("verificable", "test", "--json", "insert.rs", expected=6)
tested = json.loads(out)
check(tested["version"] == version and tested["exit_code"] == 6 and not tested["verified"]
      and [(t["name"], t["status"]) for t in tested["targets"]] == [("insert", "tested")],
      "the README loop must pass property tests without claiming a proof")

out, err = cargo("verificable", "doctor", expected=3)
check(not out and "WSL" in err and "No proof was run." in err and "Linux Rust" in err
      and f"--version ={version} verificable" in err,
      "doctor must give WSL instructions without attempting a native proof")

# Resolve the README application's normal dependency independently of the CLI.
(consumer / "Cargo.toml").write_text('[package]\nname = "consumer"\nversion = "0.0.0"\nedition = "2024"\n')
cargo("add", *dependency)
cargo("tree", "--locked", "--depth", "1")
lock = tomllib.loads(Path("Cargo.lock").read_text())
entry, = [p for p in lock["package"] if p["name"] == "verificable"]
check(entry["version"] == version, "wrong library version")
if registry == "true":
    check(entry["source"] == crates_io, "expected a crates.io dependency")
    check(entry["checksum"] == hashlib.sha256(archive.read_bytes()).hexdigest(),
          "published checksum differs from this commit's archive")
else:
    check("source" not in entry, "expected the unpacked local dependency")

# ci/package.py also staged the skill's simulation tests here.
Path("tests/scan.rs").write_text("""#[test]
fn scan_contracts_on_windows() {
    assert!(cfg!(all(windows, target_arch = "x86_64", target_env = "msvc")));
    let source = include_str!("../packet.rs");
    let plan = verificable::plan(source, None).unwrap();
    assert_eq!(plan, [
        ("increment".to_owned(), verificable::Mode::Contracts),
        ("valid_length".to_owned(), verificable::Mode::Contracts),
    ]);
}
""")
out, _ = cargo("test", "--locked", "--test", "scan", "--test", "retry", "--test", "verificable_dst")
check("test replay_duplicate_debit ... ok" in out, "the skill must replay both failing inputs")
for scenario in ("delivery", "withdraw"):
    check(f"test {scenario}::__verificable_dst ... ok" in out, f"missing {scenario} simulation")
out, err = cargo("verificable", "packet.rs", expected=3)
check(not out and "WSL" in err and "cargo verificable doctor" in err,
      "native proof must fail with WSL instructions and no evidence")
out, _ = cargo("verificable", "--json", "packet.rs", expected=3)
report = json.loads(out)
check(report["version"] == version and report["exit_code"] == 3 and report["status"] == "tool_error"
      and report["verified"] is False and report["file_verified"] is False
      and type(report["replayed"]) is int and report["replayed"] == 0
      and report["theorems"] == [] and report["rungs"] == [],
      "a native Windows attempt must not claim a proof in JSON")
out, err = cargo("run", "--locked", expected=1)
check(not out and "WSL" in err and "Evidence" in err,
      "the README application must propagate the proof failure")
subprocess.run([sys.executable, "-B", Path(__file__).resolve().parents[1] / "tokio_consumer.py"],
               check=True)

# Use a separate project with only a dev-dependency for generated tests.
project = temp / "registered"
cargo("new", "--vcs", "none", "--edition", "2024", "--lib", project)
os.chdir(project)
cargo("add", "--dev", *dependency)
shutil.copyfile(consumer / "plain.rs", "src/lib.rs")
source = Path("checks") / "packet example.rs"
source.parent.mkdir()
original = (consumer / "packet.rs").read_bytes()
source.write_bytes(original)
out, _ = cargo("verificable", "scan", "--json", source)
scan = json.loads(out)
check(scan["status"] == "scan" and scan["verified"] is False and scan["scope"] == "file"
      and not scan["blockers"] and not scan["excluded"]
      and [(t["name"], t["mode"]) for t in scan["targets"]]
      == [("increment", "contracts"), ("valid_length", "contracts")], "wrong inventory")
manifest = Path("Cargo.toml").read_bytes()
cargo("verificable", "init", source)
test = Path("tests/verificable.rs")
registered = test.read_bytes()
cargo("verificable", "update-reduced")
check(test.read_bytes() == registered, "preview changed the generated registration")
cargo("verificable", "init", source.as_posix())
check(test.read_bytes() == registered and source.read_bytes() == original
      and Path("Cargo.toml").read_bytes() == manifest
      and b'let file = "checks/packet example.rs";' in registered, "registration changed files")
out, _ = cargo("test", "--locked", "--", "--list")
check(out.splitlines().count("verify_source: test") == 1, "expected exactly one generated test")


def expect_failed_test(reason):
    out, err = cargo("test", "--locked", expected=101)
    check("verify_source ... FAILED" in out and "test result: FAILED." in out
          and reason in out + err and "replayed " not in out, "unexpected Cargo test failure")


expect_failed_test("WSL")
source.write_bytes(original.replace(b"valid_length", b"renamed"))
out, err = cargo("verificable", "--function", "valid_length", source, expected=2)
check(not out and "no supported target named valid_length" in err, "missing input accepted")
expect_failed_test("registered target valid_length is missing")
source.write_bytes(b"\n".join(line for line in original.splitlines() if not line.startswith(b"#[hax_lib::")))
expect_failed_test("registered contracts removed")
