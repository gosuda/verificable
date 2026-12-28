"""Isolated comparison for hax 0.5.1, with no edits to Lean or the input function."""
from hashlib import sha256
import os
from pathlib import Path
import re
import subprocess

temp = Path(os.environ["RUNNER_TEMP"])
cli = Path("target/debug/cargo-verificable").resolve()
url = ("https://raw.githubusercontent.com/gosuda/bitcoin-rs/"
       "9098554f5ec62c6db72dcb8cafdafacf28c2aa07/crates/wire/src/handlers/tx.rs")
tx = subprocess.check_output(["curl", "-fsSL", "--retry", "3", url])
function = b"".join(tx.splitlines(keepends=True)[818:827])
assert sha256(function).hexdigest() == "33b42326c73669ee39123c0a5a18305024c6dbe1d1c1dd5fac9e50afb567f8e5"
first = "(sequence < 0xFFFF_FFFE)"
second = "(sequence < 0xFFFF_FFFF)"
correct = "(replaceable || locktime > 0)"
incorrect = "(replaceable || locktime == 0)"
reference = ("(replaceable && sequence == 0xFFFF_FFFD) || "
             "(!replaceable && locktime > 0 && sequence == 0xFFFF_FFFE) || "
             "(!replaceable && locktime == 0 && sequence == 0xFFFF_FFFF)")

def contract(count, rhs):
    def pair(left, right, rewrite):
        if rewrite:
            return f"(if {left} {{ {right} }} else {{ !({right}) }})"
        return f"{left} == {right}"
    one = pair(first, "replaceable", count == 2)
    two = pair(second, rhs, count >= 1)
    return f"sequence >= 0xFFFF_FFFD && {one} && {two}"

def read(p):
    return p.read_text() if p.is_file() else ""

def run(label, post):
    source = temp / f"{label}.rs"
    keep = temp / f"proof-{label}"
    source.write_bytes(f"#[hax_lib::ensures(|sequence| {post})]\n".encode() + function)
    result = subprocess.run([cli, "--keep", keep, source], capture_output=True, text=True)
    if (keep / "src/lib.rs").exists():
        assert source.read_bytes() == (keep / "src/lib.rs").read_bytes()
    spec = read(keep / "proofs/lean/Subject/Extraction/Specs.lean")
    build = read(keep / "build.log")
    lowered = "4294967295#u32" in spec and re.search(r"4294967295#u32\)\s*=\s*\w+", spec) is not None
    mismatch = "Specs.lean" in build and "Prop" in build and "Bool" in build
    opened = "DIAGNOSTICS OPEN" in read(keep / "prove.log")
    replayed = read(keep / "replay.log").strip() == "replaying VerificableProof"
    goals = re.search(r"^verified subject.create_tx_sequence.spec.proof goals=([1-9][0-9]*) .* mode=contracts$", result.stdout, re.M)
    summary = (f"{label}: exit={result.returncode}, Specs equality={lowered}, "
               f"Prop/Bool mismatch={mismatch}, open={opened}, replay={replayed}, "
               f"goals={goals[1] if goals else 0}")
    print(summary, flush=True)
    with open(os.environ["GITHUB_STEP_SUMMARY"], "a") as out:
        print(f"- {summary}", file=out)
    if result.returncode == 0:
        assert goals and replayed and "replayed 1 theorem(s) vrml=" in result.stdout
    else:
        assert not replayed and not goals
    if result.returncode == 1:
        assert opened
    return result.returncode, mismatch

original = run("original", contract(0, correct))
control = run("reference", reference)
normalized = run("both-conditional", contract(2, correct))
false_case = run("both-false", contract(2, incorrect))
single = run("second-conditional", contract(1, correct))
if single[0] == 0:
    assert run("second-false", contract(1, incorrect))[0] == 1
assert original == (3, True)
assert control[0] == 0
assert normalized[0] == 0 and false_case[0] == 1
