"""Change only real hax output, between extraction and verification.

Run from the repository root with CI's cargo-hax 0.5.1 (c11a456), Lean
v4.36.0 and cargo-verificable on PATH. Use the same Rust 1.100.1 and
nightly-2026-11-25 for both runs. The manifest pins Aeneas and hax-lean.

  python3 ci/translation.py --quick "$RUNNER_TEMP"  # Verify, after ci/plain.sh
  python3 ci/translation.py --fresh "$HOME/translation"  # standalone full matrix

To reproduce the historical verdicts, put the published v0.3.0 CLI on PATH.
The measurements used 675f1034a9953bf02838c3407250b7b63a3a020d. Release
720e048156f20922ffeca34057e3f7a9b9243ea7 has identical Rust and Lean code,
cases and Cargo.lock. Only README, the package description and its CI check
changed.

  python3 ci/translation.py --baseline --fresh "$HOME/translation-030"

Choose a private directory with no Cargo settings above it. Omit --fresh to
reuse the pristine --keep trees and dependency cache. --quick exercises both
failure stages through the CLI and tests the remaining edits against the
generated Lean correspondence proofs. Otherwise every edit goes through
the CLI, including a fresh hax extraction.

These are regression tests of specific translation errors. They do not prove
that hax or the reference translation implements Rust semantics in general.
"""
import argparse
import hashlib
import json
import os
import re
import shlex
import shutil
import subprocess
import tempfile
from pathlib import Path
from typing import NamedTuple

LEAN = Path("proofs/lean")
EXTRACTION = Path("Subject/Extraction")
OBJECTS = Path(".lake/build/lib/lean")
ACCOUNT = "verificable_method_4163636f756e74_"
PRECONDITIONS = {ACCOUNT + "increment", "increment"}


class Input(NamedTuple):
    keep: str
    targets: tuple
    digest: str
    # Method wrapping and the implicit panic-freedom contract change src/lib.rs.
    prepared: str = ""


INPUTS = {
    "account": Input("methods/account", tuple(ACCOUNT + t for t in ("balance", "set", "increment")),
                     "45fb1a66a2334258a11b5007cb71fd4ae286fb00dc1f8df3e5b92ae6396c4a65",
                     "9202019e21450dcc4f58271a27a3ba428fdf970350217bbe503847f22b303f4b"),
    "references": Input("references/good", ("read", "replace"),
                        "8851d1b114bba041d1a73bebdf3486261221ac832bf16870b04a01308a3b0a05"),
    "calls": Input("calls/good", ("choose", "forward"),
                   "07def2f11ad96ffed96a1dda1cdd66c2d09f2c1435323d1c756937e67db5d380"),
    "packet": Input("good", ("increment", "valid_length"),
                    "33e82988762115e08d65500ab486e9cf8d0d15a1ab66eb397008788d5a57035b"),
    "plain": Input("plain/good", ("bump",),
                   "d30bdd006c9ba3c869297bd0a728ab2e62b8caa3c039c5b481c5d3940c2f0f61",
                   "0ff7fc6152833296029e42fae0f0dbc34f00be60fbf2f0ddd01a319dda243543"),
}


class Mutation(NamedTuple):
    source: str
    name: str
    target: str
    old_verdict: str
    fun: tuple = ()
    spec: tuple = ()
    layout: tuple = ()

    @property
    def verdict(self):
        return "auditSpec" if self.target.endswith(".spec") else "correspondence"


AUDIT_ERRORS = {
    "auditDirect": "wrong direct call from subject.forward to subject.choose",
    "auditCall": f"wrong arguments or return state for subject.{ACCOUNT}set calling subject.Account.set",
    "auditSpec": "wrong spec assembly for subject.forward",
}
WRONG_RETURN = ("ok (self.balance, { self with balance := x })",
                "ok (self.id, { self with balance := x })")
SWAP = ("choose y x", "choose x y")
MUTATIONS = [
    # 0.3.0 verified these, including the simultaneous body and contract edits.
    Mutation("account", "return-and-contract", ACCOUNT + "set", "verified", WRONG_RETURN,
             ("if i = verificable_field0", "if i = verificable_field1")),
    Mutation("account", "lost-write-and-contract", ACCOUNT + "set", "verified",
             ("{ self with balance := x }", "{ self with balance := self.balance }"),
             ("if i1 = x", "if i1 = verificable_field0")),
    Mutation("account", "narrow-domain", ACCOUNT + "increment.pre", "verified",
             spec=("verificable_field0 < 100#u32", "verificable_field0 < 99#u32")),
    Mutation("account", "field-layout", "Account", "verified",
             layout=("  balance : Std.U32\n  id : Std.U32", "  id : Std.U32\n  balance : Std.U32")),
    Mutation("references", "borrow-and-contract", "replace", "verified",
             ("ok (x, next)", "ok (x, x)"), ("ok (x_future = next)", "ok (x_future = x)")),
    Mutation("references", "reversed-pair-and-contract", "replace", "verified",
             ("ok (x, next)", "ok (next, x)"), ("let (old, x_future)", "let (x_future, old)")),
    Mutation("references", "shared-read-and-contract", "read", "verified",
             ("  ok x\n", "  ok 0#u16\n"), ("ok (r = x)", "ok (r = 0#u16)")),
    # Both uses of the inputs inside .spec change. Even the original proof
    # succeeds, since it quantifies over all pairs of inputs.
    Mutation("calls", "spec-arguments", "forward.spec", "verified",
             spec=("forward x y\n  ⦃ ⇓ res => ⌜ (forward.post x y res).holds ⌝ ⦄",
                   "forward y x\n  ⦃ ⇓ res => ⌜ (forward.post y x res).holds ⌝ ⦄")),
    Mutation("packet", "weak-post", "increment.post", "verified",
             spec=("ok (result = i)", "ok (result >= i)")),
    Mutation("packet", "vacuous-pre", "increment.pre", "verified",
             spec=("ok (x < 255#u8)", "ok (x < 0#u8)")),
    Mutation("packet", "boundary-and-contract", "valid_length", "verified",
             ("length < 4097#u32", "length < 4096#u32"), ("length <= 4096#u32", "length <= 4095#u32")),
    Mutation("plain", "multiply-instead-of-add", "bump", "verified", ("x + 1#u8", "x * 1#u8")),
    # Controls already blocked by proof search or by a specific 0.3.0 audit.
    Mutation("account", "return-only", ACCOUNT + "set", "open_goals", WRONG_RETURN),
    Mutation("references", "lost-borrow-write", "replace", "open_goals", ("ok (x, next)", "ok (x, x)")),
    Mutation("calls", "swapped-arguments", "forward", "open_goals", SWAP),
    Mutation("plain", "overflow-at-255", "bump", "open_goals", ("x < 255#u8", "x <= 255#u8")),
    Mutation("calls", "swapped-arguments-and-contract", "forward", "auditDirect", SWAP,
             ("forward.post (x : Std.U32) (y : Std.U32)", "forward.post (y : Std.U32) (x : Std.U32)")),
    Mutation("account", "swapped-fields-and-contract", ACCOUNT + "set", "auditCall",
             ("(verificable_result, verificable_self.balance, verificable_self.id)",
              "(verificable_result, verificable_self.id, verificable_self.balance)"),
             ("if i1 = x\n       then ok (i2 = verificable_field1)",
              "if i2 = x\n       then ok (i1 = verificable_field1)")),
]


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def pinned_source(name):
    path = Path("cases") / (name + ".rs")
    check(hashlib.sha256(path.read_bytes()).hexdigest() == INPUTS[name].digest, f"changed {path}")
    return path


def check_rust(name, workspace):
    pinned_source(name)
    case = INPUTS[name]
    actual = hashlib.sha256((workspace / "src/lib.rs").read_bytes()).hexdigest()
    check(actual == (case.prepared or case.digest), f"{name}: changed hax input")


def check_lean(name, log):
    # On first use elan logs the toolchain installation before lean --githash runs.
    lines = log.splitlines()
    check(lines and lines[-1] == "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9"
          and all(line.startswith(("info: downloading ", "info: installing ")) for line in lines[:-1]),
          f"{name}: expected Lean v4.36.0")


def check_build(name, workspace):
    check_rust(name, workspace)
    hax = (workspace / "hax.log").read_text().splitlines()
    check("version=0.5.1" in hax and "commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39" in hax,
          f"{name}: expected pinned hax 0.5.1")
    check_lean(name, (workspace / "lean.log").read_text())
    manifest = "lake-manifest.json"
    check((workspace / LEAN / manifest).read_bytes() == (Path("lean") / manifest).read_bytes(),
          f"{name}: changed Lean dependencies")
    check_extraction((workspace / "build.log").read_text(), workspace / LEAN, ("Types", "Funs", "Specs"))


def check_extraction(build, lean, modules):
    for module in modules:
        obj = lean / OBJECTS / EXTRACTION / (module + ".olean")
        check(f"Built Subject.Extraction.{module} " in build and obj.is_file(),
              f"expected a fresh build of Subject.Extraction.{module}")


def check_verified(name, workspace, baseline):
    audit = (workspace / "audit.log").read_text().splitlines()
    expected = ["subject." + t for t in INPUTS[name].targets]
    checked = [s.split()[2] for s in audit if s.startswith("VERIFICABLE CHECKED ")]
    check(checked == [t + ".spec.proof" for t in expected], f"{name}: missing theorem")
    check((workspace / "replay.log").read_text().strip() == "replaying VerificableProof",
          f"{name}: missing proof replay")
    if baseline:
        check(not (workspace / LEAN / "Correspondence.lean").exists(), "expected 0.3.0 controls")
        return
    for marker in ("CORRESPONDENCE", "SPEC"):
        prefix = f"VERIFICABLE {marker} "
        check([s[len(prefix):] for s in audit if s.startswith(prefix)] == expected,
              f"{name}: missing {marker} audit")
    parts = [item for t in expected for item in (t, t + ".post")]
    parts.extend("subject." + t + ".pre" for t in INPUTS[name].targets if t in PRECONDITIONS)
    related = (workspace / "correspondence.log").read_text().splitlines()
    check(sorted(related) == sorted("VERIFICABLE RELATED " + part for part in parts),
          f"{name}: wrong correspondence inventory")
    for log, module in (("correspondence-replay", "Correspondence"), ("spec-replay", "Check")):
        check((workspace / (log + ".log")).read_text().strip() == f"replaying {module}",
              f"{name}: missing {module} replay")


def check_errors(module, output, expected):
    # Reject missing, duplicate or unrelated diagnostics, even if one matched.
    prefix = rf"^{module}\.lean:\d+:\d+: error: "
    actual = [re.sub(prefix, "", s) for s in output.splitlines()
              if re.search(r"\b(error|warning)(\([^)]*\))?:", s)]
    check(sorted(actual) == sorted(expected), f"expected {expected}, got {actual}")


def correspondence(t):
    prefix = "Verificable.Source." + t
    return {
        "body": prefix + ".body_eq",
        "pre": prefix + ".pre_eq" if t in PRECONDITIONS else None,
        "post": prefix + ".post_eq",
        "spec": f"subject.{t}.spec.correspondence",
        "layout": f"Verificable.Source.layout_{t}" if t.startswith(ACCOUNT) else None,
    }


def verify(name, workspace, verdict, baseline, env=None):
    # Allow the CLI's 2700 s budget for a cold cache or a busy dependency lock.
    p = subprocess.run(["cargo", "verificable", "--json", "--keep", workspace, pinned_source(name)],
                       env=env, text=True, capture_output=True, timeout=3000)
    check(p.stdout.strip(), f"{name}: no CLI report (exit {p.returncode})")
    report = json.loads(p.stdout)
    code = {"verified": 0, "open_goals": 1}.get(verdict, 3)
    success = code == 0
    status = verdict if code != 3 else "tool_error"
    stage = (report["error"] or {}).get("stage")
    check(p.returncode == report["exit_code"] == code and report["status"] == status
          and report["verified"] is success and report["file_verified"] is success,
          f"{name}: expected {verdict}, got {report['status']} at {stage} (exit {p.returncode})")
    if not success:
        want = {"open_goals": "prove", "correspondence": "correspondence"}.get(verdict, "audit")
        check(stage == want, f"{name}: expected {want}, got {stage}")
    expected = INPUTS[name].targets
    check(report["scope"] == "file" and tuple(t["extracted"] for t in report["targets"]) == expected,
          f"{name}: changed selection")
    proofs = [f"subject.{t}.spec.proof" for t in expected] if success else []
    check(report["replayed"] == len(proofs) and [p["name"] for p in report["theorems"]] == proofs,
          f"{name}: wrong proof inventory")
    check_build(name, workspace)
    if success:
        check_verified(name, workspace, baseline)
        if not baseline:
            check([p["correspondence"] for p in report["theorems"]] == [correspondence(t) for t in expected],
                  f"{name}: incorrect public correspondence evidence")
        return
    for log in ("replay", "correspondence-replay", "spec-replay"):
        check(not (workspace / (log + ".log")).exists(), f"{name}: unexpected {log} stage")
    if stage == "prove":
        check((workspace / "prove.log").read_text().endswith("DIAGNOSTICS OPEN\n"),
              f"{name}: expected exhausted proof search")
    elif stage == "audit":
        check((workspace / "prove.log").read_text().endswith("DIAGNOSTICS CLEAN\n"),
              f"{name}: the original proof failed")
        check_errors("Check", (workspace / "audit.log").read_text(), [AUDIT_ERRORS[verdict]])
    else:
        for log in ("messages", "prove", "audit"):
            check(not (workspace / (log + ".log")).exists(), f"{name}: unexpected {log} stage")


def make_edits(mutation, lean, scratch):
    for module, edit in (("Funs", mutation.fun), ("Specs", mutation.spec), ("Types", mutation.layout)):
        if not edit:
            continue
        file = module + ".lean"
        original = (lean / EXTRACTION / file).read_text()
        old, new = edit
        check(old != new and original.count(old) == 1, f"{mutation.name}: hax output changed")
        (scratch / file).write_text(original.replace(old, new))
    if mutation.layout:
        # Relabel all field uses, leaving Account.impl.balance and docs alone.
        original = (lean / EXTRACTION / "Funs.lean").read_text()
        body, count = re.subn(r"(?<!impl\.)(?<!::)\b(balance|id)\b",
                              lambda m: "id" if m[0] == "balance" else "balance", original)
        check(count == 15, "unexpected Account field references")
        (scratch / "Funs.lean").write_text(body)


def check_set_sample(original, test, scratch):
    # ci/methods.sh observes (3, 7, 9) in Rust. Check that both the extracted
    # wrapper and its contract switch to (9, 7, 9) on this same input.
    sample = scratch / "Sample.lean"
    for workspace, result, rejected in ((original, 3, 9), (test, 9, 3)):
        sample.write_text(f"""import Subject.Extraction
open Aeneas Aeneas.Std Aeneas.Std.RustM
example : subject.{ACCOUNT}set 3#u32 9#u32 7#u32 = ok ({result}#u32, 7#u32, 9#u32) := by
  simp only [subject.{ACCOUNT}set, subject.Account.set, Aeneas.Std.bind_ok]
  rfl
example : subject.{ACCOUNT}set.post 3#u32 9#u32 7#u32 ({result}#u32, 7#u32, 9#u32) = ok true := rfl
example : subject.{ACCOUNT}set.post 3#u32 9#u32 7#u32 ({rejected}#u32, 7#u32, 9#u32) = ok false := rfl
""")
        subprocess.run(["lake", "env", "lean", "-DwarningAsError=true", sample],
                       cwd=workspace / LEAN, check=True, timeout=120)


def cli_trial(mutation, original, scratch, baseline):
    # Wrap only the test process's cargo-hax. Delegate every invocation to
    # the real binary and install the edits after a successful extraction.
    real = shutil.which("cargo-hax")
    check(real, "put cargo-hax on PATH")
    wrapper = scratch / "cargo-hax"

    def quote(path):
        return shlex.quote(str(path))

    script = ["#!/bin/sh", "set -eu", f'{quote(Path(real).resolve())} "$@"',
              'if [ "$1" = hax ] && [ "$2" = into ] && [ "$3" = lean ]; then',
              f'  cmp {quote(original / "src/lib.rs")} src/lib.rs']
    for path in scratch.glob("*.lean"):
        dest = LEAN / EXTRACTION / path.name
        script += [f"  cmp {quote(original / dest)} {dest}", f"  cp {quote(path)} {dest}"]
    wrapper.write_text("\n".join(script + ["fi", ""]))
    wrapper.chmod(0o700)
    # Model the CLI's Cargo-home lookup even if its bin directory is not on PATH.
    home = Path(os.environ.get("CARGO_HOME", Path.home() / ".cargo"))
    env = dict(os.environ, PATH=os.pathsep.join((str(scratch), os.environ["PATH"], str(home / "bin"))))
    test = scratch / "trial"
    verdict = mutation.old_verdict if baseline else mutation.verdict
    verify(mutation.source, test, verdict, baseline, env)
    for module in ("Funs", "Specs", "Types", "ProofObligations"):
        path = LEAN / EXTRACTION / (module + ".lean")
        edit = scratch / path.name
        expected = edit if edit.exists() else original / path
        check(expected.read_bytes() == (test / path).read_bytes(), f"{mutation.name}: unexpected {module}")
    scripts = ["VerificableProof.lean", "Check.lean"]
    if not baseline:
        scripts.append("Correspondence.lean")
    for file in scripts:
        check((original / LEAN / file).read_bytes() == (test / LEAN / file).read_bytes(),
              f"{mutation.name}: changed {file}")
    if mutation.name == "return-and-contract":
        check_set_sample(original, test, scratch)
    if verdict == "correspondence":
        return (test / "correspondence.log").read_text()


def lean_trial(original, scratch):
    # Keep the pinned dependencies but do not copy the tested objects.
    lean = scratch / "lean"
    modules = ["Funs", "Specs"]
    if (scratch / "Types.lean").exists():
        modules.append("Types")
    excluded = modules + ["Extraction", "Correspondence", "VerificableProof"]
    shutil.copytree(original / LEAN, lean, symlinks=True,
                    ignore=shutil.ignore_patterns(*(module + ".olean*" for module in excluded)))
    for path in scratch.glob("*.lean"):
        shutil.copyfile(path, lean / EXTRACTION / path.name)
    env = dict(os.environ, LAKE_ARTIFACT_CACHE="false", LAKE_RESTORE_ARTIFACTS="false")
    build = subprocess.run(["lake", "build", "Subject.Extraction"], cwd=lean, env=env, text=True,
                           stdout=subprocess.PIPE, stderr=subprocess.STDOUT, timeout=180)
    check(build.returncode == 0, f"mutated extraction failed to build (exit {build.returncode})")
    check_extraction(build.stdout, lean, modules)
    p = subprocess.run(["lake", "env", "lean", "-DwarningAsError=true", "-o",
                        OBJECTS / "Correspondence.olean", "Correspondence.lean"],
                       cwd=lean, env=env, capture_output=True, text=True, timeout=120)
    check(p.returncode == 1, f"expected a correspondence error, got exit {p.returncode}")
    return p.stdout + p.stderr


def check_mismatch(mutation, output):
    if mutation.layout:
        expected = ["wrong field order for Account", "Not a definitional equality: the left-hand side",
                    "Type mismatch"] * len(INPUTS["account"].targets)
    else:
        expected = ["VERIFICABLE MISMATCH subject." + mutation.target]
        if mutation.fun and mutation.spec:
            expected.append(expected[0] + ".post")
    check_errors("Correspondence", output, expected)


def main():
    parser = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    parser.add_argument("root", type=Path, help="Verify workspaces or a private scratch root")
    parser.add_argument("--fresh", action="store_true", help="extract and verify the five controls first")
    mode = parser.add_mutually_exclusive_group()
    mode.add_argument("--baseline", action="store_true", help="check historical verdicts with the 0.3.0 CLI")
    mode.add_argument("--quick", action="store_true", help="reuse clean builds for most mutations")
    args = parser.parse_args()
    root = args.root.resolve()
    if args.baseline:
        version = subprocess.check_output(["cargo", "verificable", "--version"], text=True)
        check(version.strip() == "verificable 0.3.0", "historical run requires 0.3.0")
    for name, case in INPUTS.items():
        workspace = root / case.keep
        if args.fresh:
            check(not workspace.exists(), f"{case.keep} already exists, use a fresh root")
            workspace.parent.mkdir(exist_ok=True, parents=True)
            verify(name, workspace, "verified", args.baseline)
        else:
            check_build(name, workspace)
            check_verified(name, workspace, args.baseline)
        print(f"{name}: control proofs={len(case.targets)}, Rust sha256={case.digest}", flush=True)
    for change in MUTATIONS:
        workspace = root / INPUTS[change.source].keep
        cli = not args.quick or change.name == "return-and-contract" or change.verdict == "auditSpec"
        print(f"{change.name} ({'CLI' if cli else 'Lean'}) ", end="", flush=True)
        with tempfile.TemporaryDirectory(dir=root) as tmp:
            scratch = Path(tmp)
            make_edits(change, workspace / LEAN, scratch)
            if cli:
                output = cli_trial(change, workspace, scratch, args.baseline)
            else:
                output = lean_trial(workspace, scratch)
            if not args.baseline and change.verdict == "correspondence":
                check_mismatch(change, output)
            check_rust(change.source, workspace)
            if args.baseline:
                print(f"0.3.0 {change.old_verdict}", flush=True)
            else:
                print(f"blocked by {change.verdict} (0.3.0: {change.old_verdict})", flush=True)


if __name__ == "__main__":
    main()
