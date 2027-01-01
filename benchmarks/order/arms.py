"""Build the same patched ladder twice. Reverse the whole heuristics patch only for upstream."""
from hashlib import sha256
from pathlib import Path
import re
import subprocess
import tempfile

from dependencies import ROOT

HERE = Path(__file__).resolve().parent
ARMS = ("identity", "adaptive", "upstream")
PATCHED = "ea55826f7b882b88e836ac6ebf7b305255f35878e4d381eab35ec2ea4c16cf41"
UPSTREAM = "2a80d184caf2787ed88ba61d30ea611159e0fe9d16623e667d148733445340f3"
PATCH = "2927d5f079b657f40ae21cd7281f544de6db7e6239b849abd85bd6c4bbe3bc62"


def require(condition, reason):
    if not condition:
        raise ValueError(reason)


def digest(data):
    return sha256(data.encode() if isinstance(data, str) else data).hexdigest()


def upstream(patched):
    patch = (ROOT / "ci/heuristics.patch").read_bytes()
    require(digest(patch) == PATCH, "heuristics.patch changed")
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "Upstream.lean"
        path.write_text(patched)
        subprocess.run(["patch", "-R", "-f", "-s", "-F", "0", path], input=patch, check=True)
        result = path.read_text()
    require(digest(result) == UPSTREAM, "upstream without SMT changed")
    return result


def replace(text, before, after):
    require(text.count(before) == 1, f"expected one {before!r}")
    return text.replace(before, after)


def instrument(text, arm):
    require(arm in ARMS, "unknown arm")
    text = replace(text, "import Vermilion.Metadata", "import Meter\nimport Vermilion.Metadata")
    if arm == "upstream":
        text = replace(text, "let some _ := goal", "let some goal := goal")
        hint = "none"
    else:
        text = replace(text, "let rungs := if preferNlinarith (facts.push target) then",
                       "let hint := preferNlinarith (facts.push target)\n"
                       "  let suggested := if hint then")
        choice = str(arm == "adaptive").lower()
        text = replace(text, "  else rungs\n", "  else rungs\n"
                       f"  let rungs := if {choice} then suggested else rungs\n")
        hint = "(some hint)"
    text = replace(text, "  let mut failures : List String := []",
                   f"  let mut remaining ← Meter.start goal {hint} rungs\n"
                   "  let mut failures : List String := []")
    text = replace(text, "    let attempt := do",
                   "    let allowance := min remaining (cap * 1000)\n"
                   "    let attempt := do")
    text = replace(text, "maxHeartbeats := cap * 1000", "maxHeartbeats := allowance")
    text = replace(text, """    let saved ← Tactic.saveState
    let outcome ← tryCatchRuntimeEx (tryTactic? attempt)
      fun _ => do saved.restore; pure none""",
                   """    let (outcome, used) ← Meter.attempt goal name allowance attempt
    remaining := remaining - used""")
    return replace(text, "    | none => failures := failures ++ [name]",
                   """    | none =>
      if remaining == 0 then throwError "order: goal heartbeat limit reached"
      failures := failures ++ [name]""")


def ladders():
    source = (ROOT / "lean/Vermilion/Obligations.lean").read_text()
    require(digest(source) == PATCHED, "patched ladder changed")
    arms = {arm: instrument(upstream(source) if arm == "upstream" else source, arm)
            for arm in ARMS}
    require(replace(arms["identity"], "if false then suggested", "if true then suggested")
            == arms["adaptive"], "paired sources differ outside the order choice")
    return arms


def scripts(source, audit, name, total):
    header, *proofs, end = re.split(r"(?=^theorem |^end subject$)", source, flags=re.M)
    imports, *checks = audit.strip().split("\n\n")
    require(end.strip() == "end subject", "unexpected CLI proof")
    proof, = [p for p in proofs if f'verificable_goals "{name}"' in p]
    check, = [c for c in checks if f"Verificable.audit `subject.{name} " in c]
    require(proof.count('using "vrml"') == 1 and "sorry" not in proof, "unexpected closer")
    header = replace(header, "import Vermilion.Obligations\n", "import Order\n")
    header = replace(header, "namespace subject", f"set_option order.goalBudget {total}\nnamespace subject")
    imports = replace(imports, "import VerificableProof\n", "import Trial\n")
    return header + proof + end, imports + "\n\n" + check + "\n"


# Fixed before timing. The timeout repeats increment with a smaller total.
GROUPS = {
    "tuning": {"increment": 4, "valid_length": 3, "added_cells": 8,
               "savings": 15, "bulk_savings": 41},
    "held_out": {"headroom": 3, "square_growth": 8, "spare_capacity": 9},
    "controls": {"off_by_one": 2, "timeout": 4},
}
CASES = {case: split for split, cases in GROUPS.items() for case in cases}
ROUNDS = 4
WATCHDOG = 120
CLI_FLAGS = ["--fresh", "--no-cache", "--json", "--timeout", "600", "--keep"]


def subject(case):
    return "increment" if case == "timeout" else case


def budget(case):
    return 1 if case == "timeout" else 100000


def inputs():
    packet = (ROOT / "cases/packet.rs").read_text()
    grid = (ROOT / "demo/grid/grid.rs").read_text()
    controls = (ROOT / "ci/controls.sh").read_text()
    prices, = re.findall(r"cat >> arithmetic.rs <<'RS'\n(.*?)\nRS\n", controls, re.S)
    return {"tuning": packet + "\n" + grid + prices + "\n",
            "held_out": (HERE / "held_out.rs").read_text(),
            "controls": (HERE / "false.rs").read_text()}


def schedule():
    for i in range(ROUNDS):
        for j, case in enumerate(CASES):
            pair = ARMS[:2]
            for arm in (pair if (i + j) % 2 == 0 else pair[::-1]):
                yield i + 1, case, arm
    for case in CASES:
        yield 0, case, "upstream"


def sources():
    files = [ROOT / "lean" / p for p in ("input.toml", "input.lock", "lake-manifest.json",
             "mathlib-modules", "Source.lean", "Audit.lean", "SpecAudit.lean",
             "CorrespondenceAudit.lean", "Diagnostics.lean")]
    files.extend(sorted((ROOT / "lean/Vermilion").rglob("*.lean")))
    files.extend([HERE / p for p in ("arms.py", "dependencies.py", "run.py", "Meter.lean",
                                      "witness.rs", "held_out.rs", "false.rs")])
    files.extend(ROOT / p for p in ("ci/heuristics.patch", "ci/controls.sh", "cases/packet.rs",
                                     "demo/grid/grid.rs"))
    return {str(p.relative_to(ROOT)): digest(p.read_bytes()) for p in files}


def deviations(identity):
    # Both should still prove increment. A comparison based on successful
    # traces alone would miss the absent rung and the smaller limit.
    rung = '    ("simp_grind", rungBudget, ← `(tactic| (simp_all <;> grind))),\n'
    return {"missing_rung": replace(identity, rung, ""),
            "lower_limit": replace(identity, "defValue := 50000", "defValue := 49999")}
