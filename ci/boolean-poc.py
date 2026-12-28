"""Isolated comparison for hax 0.5.1, with no edits to Lean or the input function."""
from hashlib import sha256
import os
from pathlib import Path
import shutil
import subprocess

temp = Path(os.environ["RUNNER_TEMP"])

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

for label, post in [("original", contract(0, correct)), ("both", contract(2, correct)), ("reference", reference)]:
    root = temp / label
    (root / "src").mkdir(parents=True)
    shutil.copyfile("lean/input.toml", root / "Cargo.toml")
    shutil.copyfile("lean/input.lock", root / "Cargo.lock")
    (root / "src/lib.rs").write_bytes(f"#[hax_lib::ensures(|sequence| {post})]\n".encode() + function)
    subprocess.run(["cargo", "hax", "into", "lean"], cwd=root, capture_output=True, check=True)
    spec = root / "proofs/lean/Subject/Extraction/Specs.lean"
    assert "create_tx_sequence" in spec.read_text()
    for i, line in enumerate(spec.read_text().splitlines(), start=1):
        if "/" not in line:
            print(f"SPEC {label} {i}: {line}")
