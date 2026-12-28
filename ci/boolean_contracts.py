"""Check temporary postcondition normalization on a pinned public Rust function."""
import json
import subprocess
import sys
from pathlib import Path


root = Path(sys.argv[1])
tx = (root / "tx.rs").read_bytes()
item, = json.loads((root / "scan.json").read_text())["targets"]
start, end = item["start"], item["end"]
body = tx[start:end]
assert item["name"] == "create_tx_sequence"
post = (b"#[hax_lib::ensures(|sequence| sequence >= 0xFFFF_FFFD && "
        b"(sequence < 0xFFFF_FFFE) == replaceable && "
        b"(sequence < 0xFFFF_FFFF) == (replaceable || locktime > 0))]\n")

for case, contract in [("correct", post), ("false", post.replace(b"locktime > 0", b"locktime == 0"))]:
    path = root / f"{case}.rs"
    work = root / case
    # Add a contract only to a scratch copy. Preserve the original function and its context.
    source = tx[:start] + contract + tx[start:]
    path.write_bytes(source)
    result = subprocess.run(
        ["cargo", "verificable", "--function", item["name"], "--keep", work, path],
        capture_output=True, text=True)
    assert path.read_bytes() == source and (root / "tx.rs").read_bytes() == tx
    assert "normalized_postcondition=true" in result.stderr, result.returncode
    target, = json.loads((work / "selection.json").read_text())["targets"]
    assert target["name"] == item["name"] and target["normalized_postcondition"]
    assert source[target["start"]:target["end"]] == contract + body
    temporary = (work / "src/lib.rs").read_bytes()
    assert temporary.endswith(body + b"\n") and temporary.count(b"else if") >= 3
    assert contract not in temporary
    print(f"{case} exit={result.returncode} normalized_postcondition=true")
    if case == "correct":
        assert result.returncode == 0
        assert "verified subject.create_tx_sequence.spec.proof goals=2 " in result.stdout
        assert "replayed 1 theorem(s) vrml=" in result.stdout
        assert (work / "prove.log").read_text().count("[vrml.ladder] discharged by ") == 2
        for line in result.stdout.splitlines():
            if line.startswith(("verified ", "replayed ")):
                print(line)
        assert (work / "replay.log").read_text().strip() == "replaying VerificableProof"
    else:
        assert result.returncode == 1 and "DIAGNOSTICS OPEN" in (work / "prove.log").read_text()
        assert not (work / "replay.log").exists() and "replayed " not in result.stdout

# A false condition needs an independent witness. Check both expressions
# and their emitted forms on every branch, with no hax or Lean in this run.
def expression(attribute):
    return attribute.split(b"|sequence| ", 1)[1].split(b")]\n", 1)[0].decode()


rust = body.decode() + """
#[allow(unused_parens)] // Retain the exact emitted expressions for this native comparison.
fn main() {
    for replaceable in [false, true] {
        for locktime in [0u32, 1, u32::MAX] {
            let sequence = create_tx_sequence(replaceable, locktime);
"""
for case, contract in [("correct", post), ("false", post.replace(b"locktime > 0", b"locktime == 0"))]:
    original = expression(contract)
    rendered = expression((root / case / "src/lib.rs").read_bytes())
    rust += f"            assert_eq!({original}, {rendered});\n"
    expected = "true" if case == "correct" else "replaceable"
    rust += f"            assert_eq!({original}, {expected});\n"
rust += """
        }
    }
    assert_eq!(create_tx_sequence(false, 0), u32::MAX);
    println!("At (false, 0), u32::MAX < u32::MAX is false while (false || 0 == 0) is true.");
}
"""
(root / "witness.rs").write_text(rust)
subprocess.run(["rustc", "+1.100.1", "--edition=2024", "witness.rs"], cwd=root, check=True)
subprocess.run(["./witness"], cwd=root, check=True)
