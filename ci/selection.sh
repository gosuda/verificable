#!/usr/bin/env bash
# Fetch a public, immutable input into runner-local storage. No copied fixture.
set -euo pipefail
mkdir "$1"
cd "$1"
curl --retry 3 -fsSL 'https://raw.githubusercontent.com/gosuda/bitcoin-rs/9098554f5ec62c6db72dcb8cafdafacf28c2aa07/crates/wire/src/handlers/tx.rs' -o tx.rs
echo '7b27f3d6bf65bec5d0bfc4336e960febbc2582e2e0eee806765899d5aa8fea2c  tx.rs' > sha256
sha256sum -c sha256
cargo verificable scan --json tx.rs > scan.json
python3 - <<'PY'
import json
scan = json.load(open("scan.json"))
assert scan["status"] == "scan" and not scan["verified"]
assert scan["scope"] == "partial" and scan["excluded"] and not scan["blockers"]
target, = scan["targets"]
assert (target["name"], target["mode"], target["line"]) == ("create_tx_sequence", "panic-freedom", 819)
print("Selected", target, "excluded", len(scan["excluded"]))
PY
code=0
cargo verificable --strict tx.rs || code=$?
test "$code" = 2
code=0
cargo verificable --function missing tx.rs || code=$?
test "$code" = 2
cargo verificable --function create_tx_sequence --keep named tx.rs > requested.txt
grep -E '^(scope|target|verified|replayed) ' requested.txt || true
grep -q '^scope=function targets=1 ' requested.txt
grep -q '^verified subject.create_tx_sequence.spec.proof goals=0 .*closed_by=hax_mvcgen mode=panic-freedom$' requested.txt
grep -Fx 'replayed 1 theorem(s) vrml=unused' requested.txt
code=0
cargo verificable --keep discovered tx.rs > discovered.txt || code=$?
test "$code" = 4
grep '^scope=partial targets=1 ' discovered.txt
grep -q '^excluded ' discovered.txt
grep -Fx 'replayed 1 theorem(s) vrml=unused' discovered.txt
for dir in named discovered; do
  grep -Fx 'VERIFICABLE GOALS create_tx_sequence 0' "$dir/prove.log"
  grep -Fx 'VERIFICABLE CLOSED create_tx_sequence hax_mvcgen 1 0 hax_mvcgen' "$dir/prove.log"
  grep '^VERIFICABLE CHECKED subject.create_tx_sequence.spec.proof ' "$dir/audit.log"
  grep -Fx 'replaying VerificableProof' "$dir/replay.log"
  if grep -q 'vrml.ladder' "$dir/prove.log"; then exit 1; fi
done
python3 - <<'PY'
from pathlib import Path
import json
for folder, scope in [("named", "function"), ("discovered", "partial")]:
    root = Path(folder)
    selected = json.loads((root / "selection.json").read_text())
    assert selected["scope"] == scope
    assert selected["targets"] == json.load(open("scan.json"))["targets"]
    target, = selected["targets"]
    body = Path("tx.rs").read_bytes()[target["start"]:target["end"]]
    assert (root / "src/lib.rs").read_bytes() == b"#[hax_lib::ensures(|verificable_result| true)]\n" + body + b"\n"
PY
sha256sum -c sha256
