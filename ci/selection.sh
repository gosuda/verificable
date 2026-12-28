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

# Preserve the complete receiver and its enum graph in a second source file.
curl --retry 3 -fsSL 'https://raw.githubusercontent.com/gosuda/bitcoin-rs/9098554f5ec62c6db72dcb8cafdafacf28c2aa07/crates/storage/src/pruning/lease.rs' -o lease.rs
echo '3fc0b0642dfa7125bce2f00f52fa437549d3211bb8636f46335fd632b60d0d52  lease.rs' >> sha256
sha256sum -c sha256
cargo verificable scan --json --function LeaseEntry::floor lease.rs > lease.json
cargo verificable --function LeaseEntry::floor --keep lease lease.rs > getter.txt
grep '^scope=function targets=1 ' getter.txt
grep '^target LeaseEntry::floor line=67 bytes=1463..1518 mode=panic-freedom ' getter.txt
grep -Fx 'excluded generated Debug formatting impls from Charon extraction' getter.txt
grep -Fx 'replayed 1 theorem(s) vrml=unused' getter.txt
python3 - <<'PY'
from pathlib import Path
import json
inventory = json.load(open("lease.json"))
assert inventory == json.load(open("lease/selection.json"))
assert inventory["excludes_debug"] and not inventory["blockers"]
target, = inventory["targets"]
assert target["method"] == "LeaseEntry.impl.floor"
assert target["types"] == ["RetentionBudget", "LeaseKind", "LeaseEntry"]
assert {"RetentionLease::floor", "HistoryLease::floor"} <= {e["name"] for e in inventory["excluded"]}
original = Path("lease.rs").read_bytes()
projected = Path("lease/src/lib.rs").read_bytes()
for start, end in [(920,1040), (1042,1145), (1463,1518), (1856,1960)]:
    assert projected.count(original[start:end]) == 1
wrapper = target["extracted"]
assert f"pub(crate) fn {wrapper}(verificable_self: LeaseEntry)".encode() in projected
proof = Path("lease/prove.log").read_text()
assert f"VERIFICABLE CLOSED {wrapper} hax_mvcgen 1 0 hax_mvcgen" in proof.splitlines()
assert "vrml.ladder" not in proof
audit = Path("lease/audit.log").read_text()
assert f"VERIFICABLE METHOD subject.{wrapper} subject.LeaseEntry.impl.floor" in audit.splitlines()
assert f"VERIFICABLE CHECKED subject.{wrapper}.spec.proof " in audit
print("The full struct, both enums and const getter match the original bytes.")
PY
grep '^VERIFICABLE ' lease/{prove,audit}.log
grep -Fx 'replaying VerificableProof' lease/replay.log
sha256sum -c sha256
