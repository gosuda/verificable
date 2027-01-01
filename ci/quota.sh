#!/usr/bin/env bash
# Use the files shipped in the candidate, and rerun the selected method alone
# after the fix to compare its obligation with that of the broken method.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
package=target/package/verificable-0.7.0
bash "$package/demo/quota/reproduce.sh" "$1"
cd "$1"
grep -F '1 passed' ordinary.log
grep -F '5 passed' fixed-tests.log
grep -F 'Retry cancel A returned false' regression.log
grep -Fx 'DIAGNOSTICS OPEN' broken/prove.log
python3 -B "$here/results.py" open broken
grep -Fx 'VERIFICABLE CLOSED verificable_method_51756f7461_try_reserve hax_mvcgen 1 10 vrml' fixed/prove.log
grep -Fx 'VERIFICABLE CLOSED verificable_method_51756f7461_cancel hax_mvcgen 1 13 vrml' fixed/prove.log
test "$(grep -c '^\[vrml.ladder\] discharged by grind' fixed/prove.log)" = 23
grep '^VERIFICABLE ' fixed/audit.log
python3 -B "$here/results.py" logs fixed Quota::try_reserve Quota::cancel
cargo verificable --function Quota::cancel --keep repaired src/lib.rs
for module in Types Specs ProofObligations; do
  cmp "broken/proofs/lean/Subject/Extraction/$module.lean" "repaired/proofs/lean/Subject/Extraction/$module.lean"
done
cmp broken/proofs/lean/VerificableProof.lean repaired/proofs/lean/VerificableProof.lean
code=0
diff -u broken/proofs/lean/Subject/Extraction/Funs.lean repaired/proofs/lean/Subject/Extraction/Funs.lean || code=$?
test "$code" = 1
python3 - <<'CHECK'
from pathlib import Path
import json
fixed = Path("repaired/src/lib.rs").read_bytes()
assert fixed.count(b"if accepted {") == 1
assert fixed.replace(b"if accepted {", b"if releasable {") == Path("broken/src/lib.rs").read_bytes()
targets = json.load(open("fixed/selection.json"))["targets"]
assert [t["name"] for t in targets] == ["Quota::try_reserve", "Quota::cancel"]
assert all(t["mode"] == "contracts" and not t["requires"] for t in targets)
CHECK
python3 -B "$here/results.py" logs repaired Quota::cancel
