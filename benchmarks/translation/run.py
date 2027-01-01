"""Compare extraction-only and synchronized changes to the packet translations.

Run with --baseline for 0.7.0 or --semantics for the independent AST checks.
The CLI always verifies the unchanged Rust first. Only private Lean copies
are edited, compiled and replayed. See README.md for the scope of the result.
"""

import argparse
import hashlib
import json
import os
import re
import shutil
import subprocess
import sys
import tempfile
import time
from collections import Counter
from pathlib import Path
from typing import NamedTuple


HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[1]
PACKET = ROOT / "cases/packet.rs"
DIGEST = "33e82988762115e08d65500ab486e9cf8d0d15a1ab66eb397008788d5a57035b"
LEAN = Path("proofs/lean")
OBJECTS = Path(".lake/build/lib/lean")
EXTRACTION = ("Subject/Extraction/Funs", "Subject/Extraction/Specs", "Subject/Extraction")
REPLAYS = {"Correspondence": "correspondence-replay", "Check": "spec-replay",
           "VerificableProof": "replay"}
TARGETS = ("increment", "valid_length")
PARTS = ("increment", "increment.pre", "increment.post", "valid_length", "valid_length.post")
AXIOMS = {"propext", "Classical.choice", "Quot.sound"}


class Edit(NamedTuple):
    part: str
    extracted: tuple[tuple[str, str], ...]
    source: tuple[tuple[str, str], ...]
    first_difference: str
    count: int

    @property
    def symbol(self):
        name, _, part = self.part.partition(".")
        return f"«{name}».{part or 'body'}"


# Keep the intended edits independent of the observations. A different
# minimum, even if some correspondence proof fails, invalidates the trial.
CASES = {
    "add-zero": (
        Edit("increment", (("x + 1#u8", "x + 0#u8"),), (("1#u8", "0#u8"),),
             "increment(0) 1 -> 0", 256),
        Edit("increment.post", (("result > x", "result >= x"), ("x + 1#u8", "x + 0#u8")),
             (("p0 > v0", "p0 ≥ v0"), ("1#u8", "0#u8")),
             "increment.post(0,0) false -> true", 511),
    ),
    "lower-bound": (
        Edit("valid_length", (("length != 0#u32", "length > 1#u32"),),
             (("0#u32", "1#u32"), ("v0 != n0", "decide (v0 > n0)")),
             "valid_length(1) true -> false", 1),
        Edit("valid_length.post", (("length >= 1#u32", "length >= 2#u32"),),
             (("1#u32", "2#u32"),), "valid_length.post(1,false) false -> true", 2),
    ),
    "upper-bound": (
        Edit("valid_length", (("length < 4097#u32", "length < 4096#u32"),),
             (("4097#u32", "4096#u32"),), "valid_length(4096) true -> false", 1),
        Edit("valid_length.post", (("length <= 4096#u32", "length <= 4095#u32"),),
             (("4096#u32", "4095#u32"),), "valid_length.post(4096,false) false -> true", 2),
    ),
    "narrow-pre": (
        Edit("increment.pre", (("255#u8", "254#u8"),), (("255#u8", "254#u8"),),
             "increment.pre(254) true -> false", 1),
    ),
    "other-result": (
        Edit("increment.post", (("result = i", "result >= i"),), (("p0 = t0", "p0 ≥ t0"),),
             "increment.post(0,2) false -> true", 32385),
    ),
    "post-guard": (
        Edit("increment.post", (("result > x", "result >= x"),), (("p0 > v0", "p0 ≥ v0"),),
             "increment.post(255,255) false -> panic", 1),
    ),
    "avoid-panic": (
        Edit("increment", (("x + 1#u8", "if x < 255#u8 then x + 1#u8 else ok x"),),
             (("Verificable.Source.add v0 n0",
               "if v0 < 255#u8 then Verificable.Source.add v0 n0 else RustM.ok v0"),),
             "increment(255) panic -> 255", 1),
    ),
}


def check(condition, message):
    if not condition:
        raise SystemExit(message)


def run(cwd, *args, code=0, stdin=None, timeout=240):
    result = subprocess.run(args, cwd=cwd, text=True, input=stdin, capture_output=True,
                            timeout=timeout)
    if result.returncode != code or (code != 0 and result.stderr):
        raise SystemExit(f"{args} expected exit {code}, got {result.returncode}\n"
                         f"{result.stderr[-2000:]}\n{result.stdout[-4000:]}")
    return result.stdout


def rust_observations(root, rust):
    # A wrapped cc on macOS can omit the unwind data that catch_unwind needs.
    linker = ["-Clinker=/usr/bin/cc"] if sys.platform == "darwin" else []
    driver = (HERE / "oracle.rs").read_text() + "\npacket! {\n" + rust.decode() + "}\n"
    exe = root / "oracle"
    run(root, "rustc", "--edition=2024", "-Dwarnings", "-Coverflow-checks=yes",
        "-Cpanic=unwind", *linker, "-", "-o", exe, stdin=driver)
    rows = run(root, exe).splitlines()
    check(len(rows) == 256 * 258 + 4099 * 3 and "increment(255) panic" in rows,
          "incomplete Rust observations or missing checked overflow")
    return rows


def observe(lean, rust, edits):
    shutil.copyfile(HERE / "Observe.lean", lean / "Observe.lean")
    log = run(lean, "lake", "env", "lean", "-DwarningAsError=true", "--run", "Observe.lean")
    rows = log.splitlines()
    check(len(rows) == len(rust), f"expected {len(rust)} observations, got {len(rows)}")
    first = {}
    counts = Counter()
    for original, actual in zip(rust, rows):
        if original == actual:
            continue
        key, value = actual.split()
        check(original.split()[0] == key, f"observation out of order at {original}")
        part = key.split("(")[0]
        first.setdefault(part, f"{original} -> {value}")
        counts[part] += 1
    check(first == {e.part: e.first_difference for e in edits}, f"unexpected differences {first}")
    check(counts == {e.part: e.count for e in edits}, f"unexpected counts {counts}")
    for part, witness in first.items():
        print(f"  {witness} (differences={counts[part]})", flush=True)


def audit(log, semantics):
    lines = log.splitlines()
    for kind in ("SPEC", "CORRESPONDENCE", "SEMANTICS") if semantics else ("SPEC", "CORRESPONDENCE"):
        prefix = f"VERIFICABLE {kind} "
        check(sorted(s for s in lines if s.startswith(prefix)) ==
              [f"{prefix}subject.{name}" for name in TARGETS], f"missing {kind} audit")
    checked = [s.split() for s in lines if s.startswith("VERIFICABLE CHECKED ")]
    check([s[2] for s in checked] == [f"subject.{name}.spec.proof" for name in TARGETS]
          and all(len(s) == 4 and set(s[3].split(",")) <= AXIOMS for s in checked),
          f"unexpected proof audits {checked}")


def related(lines, missing=()):
    prefix = "VERIFICABLE RELATED subject."
    parts = [line.removeprefix(prefix) for line in lines if line.startswith(prefix)]
    check(sorted(parts) == sorted(set(PARTS) - set(missing)), f"wrong source equalities {parts}")


def verify(root, cli, rust, semantics):
    workspace = root / "original"
    report = json.loads(run(root, cli, "--fresh", "--json", "--keep", workspace, PACKET,
                            timeout=3000))
    expected = "0.8.0" if semantics else "0.7.0"
    check(report["version"] == expected, f"expected Verificable {expected}")
    check(report["exit_code"] == 0 and report["status"] == "verified"
          and report["verified"] is True and report["file_verified"] is True
          and report["scope"] == "file" and report["replayed"] == 2
          and tuple(t["extracted"] for t in report["targets"]) == TARGETS
          and all(t["mode"] == "contracts" for t in report["theorems"])
          and [t["name"] for t in report["theorems"]] ==
          [f"subject.{name}.spec.proof" for name in TARGETS], "incomplete CLI verification")
    lean = workspace / LEAN
    check((workspace / "src/lib.rs").read_bytes() == rust, "CLI changed packet.rs")
    hax = (workspace / "hax.log").read_text().splitlines()
    check("version=0.5.1" in hax and "commit=c11a456ec29ac39154cd5e98bc5a9dab26496b39" in hax,
          "expected pinned hax 0.5.1")
    check((workspace / "lean.log").read_text().strip() ==
          "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9", "expected Lean v4.36.0")
    check((lean / "lake-manifest.json").read_bytes() == (ROOT / "lean/lake-manifest.json").read_bytes(),
          "unexpected Lean dependencies")
    build = (workspace / "build.log").read_text()
    for name in EXTRACTION:
        check(f"Built {name.replace('/', '.')} " in build, f"missing fresh build of {name}")
    check((workspace / "prove.log").read_text().endswith("DIAGNOSTICS CLEAN\n"),
          "missing clean CLI proof diagnostics")
    related((workspace / "correspondence.log").read_text().splitlines())
    audit((workspace / "audit.log").read_text(), semantics)
    for module, log in REPLAYS.items():
        check((workspace / f"{log}.log").read_text().splitlines() == [f"replaying {module}"],
              f"missing CLI replay of {module}")
    script = (lean / "Correspondence.lean").read_text()
    check(("namespace Verificable.Semantics" in script) == semantics,
          "wrong correspondence generator for this mode")
    return lean


def change_definition(path, edit, source):
    # Restrict every substitution to one RHS. In particular never change
    # the AST, theorem statements, proof tactics or the assembled .spec.
    text = path.read_text()
    symbol = edit.symbol if source else edit.part
    definition = rf"^(?:@\[reducible\] )?def {re.escape(symbol)} [^\n]+ :=(?: do)?\n(.+?)\n\n"
    matches = list(re.finditer(definition, text, re.M | re.S))
    if source:
        matches = [m for m in matches if text.rfind("namespace Verificable.Source\n", 0, m.start()) >
                   text.rfind("end Verificable.Source\n", 0, m.start())]
    check(len(matches) == 1, f"expected one generated definition of {symbol}")
    match = matches[0]
    body = match[1]
    for before, after in edit.source if source else edit.extracted:
        check(body.count(before) == 1 and before != after, f"{symbol} no longer contains {before!r} once")
        body = body.replace(before, after)
    path.write_text(text[:match.start(1)] + body + text[match.end(1):])


def private_copy(original, lean):
    # Keep the CLI's dependency links for imports. Never run a Lake build
    # in a copy. Discard all objects and executable IR for the tested modules.
    check((original / ".lake/packages").is_symlink(), "expected shared CLI dependencies")
    modules = [Path(name).name for name in (*EXTRACTION, *REPLAYS)]
    omit = [f"{name}.{suffix}*" for name in modules for suffix in ("olean", "ir")]
    shutil.copytree(original, lean, symlinks=True, ignore=shutil.ignore_patterns(
        "llbc", "ir", "*.hash", "*.trace", "*.ilean", *omit))
    for path in lean.rglob("*"):
        if path.is_symlink():
            check(path.relative_to(lean) in (Path(".lake/packages"), OBJECTS / "Vermilion"),
                  f"unexpected link in private copy {path}")


def compile_module(lean, module):
    obj = OBJECTS / f"{module}.olean"
    check(not (lean / obj).exists(), f"stale object {obj}")
    log = run(lean, "lake", "env", "lean", "-DwarningAsError=true", "-o", obj, f"{module}.lean")
    check((lean / obj).stat().st_size > 0, f"missing object {obj}")
    return log


def semantic_failure(script, message):
    # Attribute an error to the independent theorem mentioning that Source
    # definition. Fail closed on type errors or a changed diagnostic format.
    line = message["pos"]["line"]
    lines = script.splitlines()
    check(1 <= line <= len(lines), f"invalid semantic error location {line}")
    before = "\n".join(lines[:line])
    start = before.rfind("\ntheorem ")
    namespace = before.rfind("namespace Verificable.Semantics")
    check(start >= 0, f"missing theorem at line {line}")
    theorem = before[start + 1:]
    check(not re.search(r"\n(?:end|def|namespace) ", theorem) and ":=" in theorem,
          f"error outside a proof at line {line}")
    header = theorem.split(":=", 1)[0].replace("«", "").replace("»", "")
    check(start > namespace > before.rfind("end Verificable.Semantics")
          or "Verificable.Semantics." in header, f"unrelated theorem at line {line}")
    diagnostic = message["data"].splitlines()[0]
    check((diagnostic.startswith("VERIFICABLE ") and "MISMATCH" in diagnostic)
          or diagnostic == "unsolved goals"
          or (diagnostic.startswith("Tactic `rfl` failed") and
              "not definitionally equal" in message["data"]),
          f"unexpected semantic diagnostic {diagnostic}")
    names = re.findall(r"\bSource\.(increment|valid_length)\.(body|pre|post)\b", header)
    check(len(names) == 1, f"cannot identify semantic theorem at line {line}")
    name, part = names[0]
    return name if part == "body" else f"{name}.{part}"


def reject(lean, edits, semantics):
    # No output object is requested for an expected failure. Every error
    # must come from the expected equality and the other equalities must pass.
    log = run(lean, "lake", "env", "lean", "--json", "-DwarningAsError=true",
              "Correspondence.lean", code=1)
    messages = [json.loads(s) for s in log.splitlines()]
    check(all(m["fileName"] == "Correspondence.lean" and not m["isSilent"]
              and m["severity"] in ("error", "information") for m in messages), log)
    errors = [m for m in messages if m["severity"] == "error"]
    expected = sorted(e.part for e in edits)
    if semantics:
        script = (lean / "Correspondence.lean").read_text()
        got = sorted(semantic_failure(script, m) for m in errors)
    else:
        got = sorted(m["data"].splitlines()[0] for m in errors)
        expected = [f"VERIFICABLE MISMATCH subject.{part}" for part in expected]
    check(got == expected, f"expected {expected}, got {got}")
    info = [m["data"].strip() for m in messages if m["severity"] == "information"]
    related(info, () if semantics else [e.part for e in edits])


def replay(lean, semantics):
    related(compile_module(lean, "Correspondence").splitlines())
    proof = compile_module(lean, "VerificableProof").splitlines()
    closed = [s.split()[2] for s in proof if s.startswith("VERIFICABLE CLOSED ")]
    check(tuple(closed) == TARGETS, f"incomplete contract proof {closed}")
    audit(compile_module(lean, "Check"), semantics)
    for module in REPLAYS:
        log = run(lean, "lake", "env", "leanchecker", "-v", module)
        check(log.splitlines() == [f"replaying {module}"], f"unexpected kernel replay {log}")


def trial(original, lean, rust, edits, semantics):
    private_copy(original, lean)
    for edit in edits:
        module = "Specs" if "." in edit.part else "Funs"
        change_definition(lean / f"Subject/Extraction/{module}.lean", edit, source=False)
    for module in EXTRACTION:
        compile_module(lean, module)
    observe(lean, rust, edits)
    if edits:
        reject(lean, edits, semantics=False)
        print("  extraction only rejected by Source", flush=True)
        for edit in edits:
            change_definition(lean / "Correspondence.lean", edit, source=True)
    if edits and semantics:
        reject(lean, edits, semantics=True)
        print("  synchronized changes rejected by Semantics", flush=True)
    else:
        replay(lean, semantics)
        label = "synchronized changes" if edits else "unedited copy"
        print(f"  {label} passed both audits and three kernel replays", flush=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument("--baseline", action="store_true", help="require 0.7.0 and successful replays")
    mode.add_argument("--semantics", action="store_true", help="require new semantic rejections")
    parser.add_argument("--cli", default="cargo-verificable", help="CLI on PATH or an explicit path")
    parser.add_argument("root", type=Path, help="existing private parent for disposable workspaces")
    args = parser.parse_args()
    cli = shutil.which(args.cli)
    check(cli, f"cannot find {args.cli}")
    source = PACKET.read_bytes()
    check(hashlib.sha256(source).hexdigest() == DIGEST, "unexpected cases/packet.rs")
    start = time.monotonic()
    with tempfile.TemporaryDirectory(prefix="translation-", dir=args.root.resolve(strict=True)) as tmp:
        root = Path(tmp)
        os.environ.update(TMPDIR=tmp, VERIFICABLE_INCREMENTAL="off",
                          LAKE_ARTIFACT_CACHE="false", LAKE_RESTORE_ARTIFACTS="false")
        for tool in ("cargo", "rustc"):
            version = run(root, tool, "--version").strip()
            check(version.startswith(f"{tool} 1.100.1 "), f"unexpected {version}")
        expected = "0.8.0" if args.semantics else "0.7.0"
        cli = Path(cli).resolve()
        check(run(root, cli, "--version").strip() == f"verificable {expected}",
              f"expected Verificable {expected} for this mode")
        print(f"Verificable {expected} --fresh packet.rs sha256={DIGEST}", flush=True)
        original = verify(root, cli, source, args.semantics)
        print(f"CLI replayed both original contracts in {time.monotonic() - start:.1f}s", flush=True)
        rust = rust_observations(root, source)
        print(f"rustc produced {len(rust)} observations", flush=True)
        for name, edits in [("control", ()), *CASES.items()]:
            print(name, flush=True)
            then = time.monotonic()
            with tempfile.TemporaryDirectory(dir=root) as trial_dir:
                trial(original, Path(trial_dir) / "lean", rust, edits, args.semantics)
            print(f"  {time.monotonic() - then:.1f}s", flush=True)
        check(PACKET.read_bytes() == (root / "original/src/lib.rs").read_bytes() == source,
              "Rust changed during the experiment")
    print(f"{len(CASES)} pairs completed in {time.monotonic() - start:.1f}s")


if __name__ == "__main__":
    main()
