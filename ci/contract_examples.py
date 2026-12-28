"""Run only on a disposable, unprivileged runner without secrets or services.

Usage: python3 ci/contract_examples.py REVIEWED_DIR CANDIDATE_DIR
Candidate Rust executes here. The caller provides isolation and decides approval.
Exit 0 for a complete pass, 1 for reviewed assertions, 2 for inconclusive runs.
"""
import json
import os
import re
import subprocess
import sys
import tempfile
from pathlib import Path

CASES = ("account", "calls", "names", "packet", "plain", "reading", "references")
SUITES = {
    "intent": "ci/intent.rs",
    "invariants": "tests/invariants.rs",
    "packet": "tests/packet.rs",
}
EXPECTED = """
intent::one_unit_is_enough
intent::rejected_requests_preserve_the_slot
intent::replaying_an_old_cancel_keeps_the_new_reservation
invariants::a_grid_extension_counts_the_corner_once
invariants::a_single_unit_then_full_capacity_can_each_be_refunded_only_once
invariants::balance_changes_preserve_identity_through_the_last_allowed_increment
invariants::reading_returns_the_full_unsigned_value
invariants::replacement_returns_the_previous_word_and_updates_only_the_borrowed_slot
invariants::saturating_and_conditional_increments_have_different_domains
invariants::the_caller_prefers_the_second_nonzero_argument_even_when_it_is_smaller
packet::increment_advances_every_allowed_byte_by_one
packet::valid_length_accepts_the_entire_inclusive_range
packet::valid_length_rejects_zero_and_oversized_packets
""".split()


def read(root, relative):
    if root.is_symlink():
        raise ValueError("expected a directory, not a link")
    path = root
    for part in Path(relative).parts:
        path = path / part
        if path.is_symlink():
            raise ValueError(f"unexpected link in {relative}")
    if not path.is_file():
        raise ValueError(f"missing regular file: {relative}")
    return path.read_bytes()


def stage(work, reviewed, candidate):
    for folder in ("src", "tests", "cases", "demo/quota", "demo/grid"):
        (work / folder).mkdir(parents=True)
    for ext in ("toml", "lock"):
        (work / f"Cargo.{ext}").write_bytes(read(reviewed, f"lean/input.{ext}"))

    # Compile the subjects as ordinary library modules, never with cfg(test).
    # Re-export them at the paths used by the unchanged reviewed tests.
    modules = (*CASES, "grid", "quota")
    for name in modules:
        relative = f"cases/{name}.rs" if name in CASES else f"demo/{name}/{name}.rs"
        (work / f"src/{name}.rs").write_bytes(read(candidate, relative))
        (work / relative).write_text(f"pub use subject::{name}::*;\n")
    (work / "src/lib.rs").write_text(
        "".join(f"pub mod {name};\n" for name in modules) + "pub use quota::Quota;\n"
    )
    assertions = {}
    for name, relative in SUITES.items():
        source = read(reviewed, relative)
        (work / f"tests/{name}.rs").write_bytes(source)
        assertions[name] = {
            f"tests/{name}.rs:{line}" for line, text in enumerate(source.splitlines(), 1)
            if text.lstrip().startswith((b"assert!(", b"assert_eq!("))
        }
    (work / "tests/reviewed.rs").write_text("".join(f"mod {name};\n" for name in SUITES))
    return assertions


def run(work, args, env):
    return subprocess.run(args, cwd=work, env=env, timeout=180, text=True,
                          stdin=subprocess.DEVNULL, stdout=subprocess.PIPE, stderr=subprocess.PIPE)


def build(work):
    keep = ("PATH", "HOME", "TMPDIR", "CARGO_HOME", "RUSTUP_HOME", "RUSTUP_TOOLCHAIN",
            "CARGO_FORK_AUTO_UPDATE", "CARGO_SHARED_DEPS", "CARGO_SHARE_WORKSPACE_UNITS")
    env = {k: os.environ[k] for k in keep if k in os.environ}
    env.update(CARGO_TARGET_DIR=str(work / "target"), CARGO_BUILD_BUILD_DIR=str(work / "target"))
    result = run(work, ["cargo", "test", "--locked", "--offline", "--no-run",
                        "--test", "reviewed", "--message-format=json"], env)
    if result.returncode:
        raise ValueError("could not compile the reviewed test harness offline")
    binary, = (m["executable"] for m in map(json.loads, result.stdout.splitlines())
               if m["reason"] == "compiler-artifact" and m["target"]["kind"] == ["test"]
               and m["target"]["name"] == "reviewed")
    return binary


def check(work, assertions):
    binary = build(work)
    listing = run(work, [binary, "--list", "--format=terse"], {})
    expected = sorted(f"{name}: test" for name in EXPECTED)
    if listing.returncode or sorted(listing.stdout.splitlines()) != expected:
        raise ValueError("unexpected reviewed test inventory")
    failures = []
    for name in EXPECTED:
        result = run(work, [binary, "--color=never", "--exact", name], {})
        failed = result.returncode == 101
        status = "FAILED" if failed else "ok"
        counts = (f"test result: {status}. {int(not failed)} passed; {int(failed)} failed; "
                  f"0 ignored; 0 measured; {len(EXPECTED) - 1} filtered out;")
        lines = result.stdout.strip().splitlines()
        if (result.returncode not in (0, 101)
                or lines[:2] != ["running 1 test", f"test {name} ... {status}"]
                or not lines[-1].startswith(counts)):
            raise ValueError(f"incomplete run of {name}")
        if failed:
            suite = name.partition("::")[0]
            # Candidate output can itself mention a reviewed source location.
            sites = re.findall(r"^thread .+ panicked at (.+):\d+:$", result.stdout, re.M)
            if len(sites) != 1 or sites[0] not in assertions[suite]:
                raise ValueError(f"failure outside a reviewed assertion in {name}")
            failures.append(name)
    print(f"Reviewed examples: {len(EXPECTED)} run, {len(failures)} failed")
    for name in failures:
        print(f"FAILED {name}")
    return int(bool(failures))


def main():
    if len(sys.argv) != 3:
        print(__doc__, file=sys.stderr)
        return 2
    try:
        with tempfile.TemporaryDirectory() as temp:
            work = Path(temp)
            assertions = stage(work, Path(sys.argv[1]), Path(sys.argv[2]))
            return check(work, assertions)
    except (OSError, ValueError, KeyError, TypeError, subprocess.TimeoutExpired) as exc:
        print(f"Cannot check reviewed examples: {exc}", file=sys.stderr)
        return 2


if __name__ == "__main__":
    sys.exit(main())
