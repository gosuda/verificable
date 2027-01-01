"""Run the base commit's CLI and policy against selected Git blobs.

Only inspect writes job outputs. Run replay in a separate disposable job
without credentials. Neither job grants approval.
"""
import argparse
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile

EVIDENCE = "src/proof/evidence.rs"
REGISTRATION = "tests/verificable.rs"
PACKET_DEMO = "demo/packet/packet.rs"
SOURCES = (
    EVIDENCE, "demo/quota/quota.rs", "cases/account.rs", "cases/calls.rs",
    "cases/names.rs", "cases/packet.rs", "cases/plain.rs", "cases/reading.rs",
    "cases/references.rs", "demo/grid/grid.rs",
)
EXAMPLES = ("ci/intent.rs", "tests/invariants.rs", "tests/packet.rs")
POLICY_INPUTS = (".github", "ci", "tests", "Cargo.toml", "Cargo.lock", "lean", "src/bin/compare")
POLICY = (*POLICY_INPUTS, ":(glob)demo/**/*.sh")
LIMIT = 2 * 1024 * 1024


def require(ok, reason):
    if not ok:
        raise ValueError(reason)


def git(*args):
    return subprocess.check_output(["git", *args], timeout=120)


def revisions(base, head, number):
    require(all(re.fullmatch("[0-9a-f]{40}", sha) for sha in (base, head)), "expected full commit IDs")
    require(git("rev-parse", "HEAD").decode().strip() == base, "wrong base checkout")
    if number:
        require(re.fullmatch("[1-9][0-9]*", number), "invalid PR number")
        git("fetch", "--no-tags", "--depth=1", "--no-recurse-submodules",
            "origin", f"refs/pull/{number}/head")
        require(git("rev-parse", "FETCH_HEAD").decode().strip() == head, "PR changed during fetch")
    require(git("cat-file", "-t", head) == b"commit\n", "expected proposed commit")
    print(f"Reviewed base {base}\nProposed head {head}", flush=True)


def export(commit, root):
    # Do not check out the proposal, follow its links or run its build scripts.
    paths = (*SOURCES, REGISTRATION, PACKET_DEMO, *EXAMPLES, "lean/input.lock", "lean/input.toml")
    found = set()
    for record in git("ls-tree", "-rzl", commit, "--", *paths).split(b"\0"):
        if not record:
            continue
        info, path = record.decode().split("\t", 1)
        mode, kind, oid, size = info.split()
        require(path in paths and mode in ("100644", "100755") and kind == "blob",
                "expected a regular file for every protected path")
        require(0 < int(size) <= LIMIT, f"empty or oversized {path}")
        found.add(path)
        dest = root / path
        dest.parent.mkdir(parents=True, exist_ok=True)
        dest.write_bytes(git("cat-file", "blob", oid))
    require(found == set(paths), f"missing protected files: {sorted(set(paths) - found)}")
    require((root / PACKET_DEMO).read_bytes() == (root / "cases/packet.rs").read_bytes(),
            f"{PACKET_DEMO} differs from cases/packet.rs")


def check_registration(root, proposed):
    # Recreate the standard registration with the reviewed CLI and manifest.
    # No candidate manifest, configuration or generated Rust is executed.
    (root / "src/bin").mkdir(parents=True)
    (root / "src/proof").mkdir()
    for name in ("Cargo.toml", "Cargo.lock"):
        (root / name).write_bytes(git("cat-file", "blob", f"HEAD:{name}"))
    (root / "src/lib.rs").touch()
    (root / "src/bin/cargo-verificable.rs").touch()
    (root / EVIDENCE).write_bytes((proposed / EVIDENCE).read_bytes())
    p = subprocess.run(["cargo-verificable", "init", EVIDENCE], cwd=root,
                       env=dict(os.environ, CARGO_NET_OFFLINE="true"), capture_output=True, timeout=60)
    require(p.returncode == 0 and (root / REGISTRATION).read_bytes() == (proposed / REGISTRATION).read_bytes(),
            f"{REGISTRATION} does not match a fresh file registration for {EVIDENCE}")


def cli(*args, codes=(0,)):
    p = subprocess.run(["cargo-verificable", *args], capture_output=True)
    value = json.loads(p.stdout)
    require(p.returncode in codes and value.get("exit_code", p.returncode) == p.returncode,
            f"verification failed (exit {p.returncode})")
    return value


def inventory(path):
    result = cli("scan", "--json", path)
    require(result["scope"] == "file" and not result["blockers"] and result["targets"],
            "expected full coverage and no blockers")
    # Preserve test modules and other surrounding text independently of body offsets.
    source = path.read_bytes()
    outside = []
    targets = {}
    offset = 0
    for t in sorted(result["targets"], key=lambda x: x["start"]):
        require(offset <= t["start"] < t["end"] <= len(source), "invalid target range")
        outside.append(source[offset:t["start"]])
        offset = t["end"]
        require(t["name"] not in targets, "duplicate proof target")
        targets[t["name"]] = t
    outside.append(source[offset:])
    return targets, outside


def check_theorem(proof, extracted, *, requires, method):
    """Check the named source equalities independently of the proof count."""
    source = f"Verificable.Source.{extracted}"
    expected = {
        "body": f"{source}.body_eq",
        "pre": f"{source}.pre_eq" if requires else None,
        "post": f"{source}.post_eq",
        "spec": f"subject.{extracted}.spec.correspondence",
        "layout": f"Verificable.Source.layout_{extracted}" if method else None,
    }
    require(proof.get("name") == f"subject.{extracted}.spec.proof"
            and proof.get("correspondence") == expected,
            f"missing or mismatched correspondence for {extracted}")


def replayed(result, expected):
    require(result["status"] == "verified" and type(result.get("replayed")) is int
            and result["replayed"] == len(expected)
            and len(result["theorems"]) == len(expected)
            and {t["target"]: t["mode"] for t in result["theorems"]}
            == {name: t["mode"] for name, t in expected.items()},
            "missing or mismatched replay evidence")
    for proof in result["theorems"]:
        target = expected[proof["target"]]
        check_theorem(proof, target["extracted"], requires=target["requires"],
                      method=target["method"] is not None)


def compare(old, new, replay):
    previous, before = inventory(old)
    current, after = inventory(new)
    result = cli("compare", "--baseline", old, "--json", *(["--recheck"] if replay else []),
                 new, codes=(0, 5))
    changes = result["changes"]
    require(result["exit_code"] == (5 if changes else 0)
            and result["review_required"] is bool(changes)
            and result["baseline_scope"] == result["current_scope"] == "file",
            "inconsistent comparison evidence")
    for change in changes:
        print("Declaration change " + json.dumps(change))
    if before != after:
        print("Changed surrounding declarations or embedded tests")
    require(previous.keys() == current.keys(), "different target set requires a migration")
    require(all(t["mode"] != "contracts" or current[name]["mode"] == "contracts"
                for name, t in previous.items()),
            "cannot drop a contract")
    if replay:
        replayed(result["recheck"], previous)
        print(f"Reviewed contracts replayed for {sorted(previous)}")
        if changes:
            proposed = cli("--json", new)
            require(proposed["file_verified"] is True, "incomplete proposed proof")
            replayed(proposed, current)
            print(f"Proposed contracts replayed for {sorted(current)}")
    return bool(changes) or before != after


def summarize(base, head, changes):
    # Only fixed paths from the base policy and validated commit IDs go into Markdown.
    if not (summary := os.environ.get("GITHUB_STEP_SUMMARY")):
        return
    with open(summary, "a", encoding="utf-8") as out:
        print("### Reviewed contract baseline\n", file=out)
        print(f"Base `{base}` compared with head `{head}`.\n", file=out)
        if changes:
            print("| Review reason | Protected inputs |\n| --- | --- |", file=out)
            for reason, paths in changes.items():
                print(f"| {reason} | {', '.join(f'`{p}`' for p in paths)} |", file=out)
        else:
            print("The comparison flagged no changes for review.", file=out)
        print("\nLogical implication remains unknown. See the separate proof, example and approval checks.",
              file=out)


def check_files(args, root, old, new):
    base, head = args.base, args.head
    changes = {}
    affected = git("diff", "--no-renames", "--name-only", "-z", base, head, "--", *POLICY)
    if affected:
        print("Review changes to tests, verification policy or build inputs")
        paths = affected.split(b"\0")
        changes["Tests, policy or build inputs"] = [
            group for group in (*POLICY_INPUTS, "demo")
            if any(path == group.encode() or path.startswith(group.encode() + b"/") for path in paths)
        ]
    for path in (REGISTRATION, *EXAMPLES):
        if (old / path).read_bytes() != (new / path).read_bytes():
            print(f"Changed {path}")
            reason = "Registration" if path == REGISTRATION else "Independent examples"
            changes.setdefault(reason, []).append(path)
    proofs = False
    for path in SOURCES:
        changed = (old / path).read_bytes() != (new / path).read_bytes()
        print(f"Checking {path}" + (" (changed)" if changed else ""), flush=True)
        if compare(old / path, new / path, changed and args.action == "replay"):
            changes.setdefault("Declarations or tests", []).append(path)
        proofs |= changed
    check_registration(root / "package", new)
    if args.action == "inspect":
        review = bool(changes)
        summarize(base, head, changes)
        print(f"Review required: {review}. Logical implication: unknown.")
        if review:
            print(f"Verificable-Approve: {base} {head}")
        if os.environ.get("GITHUB_OUTPUT"):
            with open(os.environ["GITHUB_OUTPUT"], "a") as out:
                print(f"review={str(review).lower()}", file=out)
                print(f"proofs={str(proofs).lower()}", file=out)


def evaluate(args, root):
    revisions(args.base, args.head, args.pr)
    old, new = root / "reviewed", root / "proposed"
    export(args.base, old)
    export(args.head, new)
    if args.action == "inspect":
        check_files(args, root, old, new)
        return
    try:
        check_files(args, root, old, new)
    finally:
        # Report independent counterexamples even when a proof fails. Running
        # candidate Rust last also keeps it away from the job's proof inputs.
        examples = subprocess.run([sys.executable, "-I", "ci/contract_examples.py", old, new])
    require(examples.returncode == 0, f"reviewed examples failed (exit {examples.returncode})")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("action", choices=("inspect", "replay"))
    parser.add_argument("base")
    parser.add_argument("head")
    parser.add_argument("--pr", default="")
    args = parser.parse_args()
    try:
        with tempfile.TemporaryDirectory() as tmp:
            evaluate(args, Path(tmp))
    except (ValueError, OSError, KeyError, TypeError, subprocess.SubprocessError) as error:
        print(f"Contract check failed: {error}", file=sys.stderr)
        return 2
    return 0


if __name__ == "__main__":
    sys.exit(main())
