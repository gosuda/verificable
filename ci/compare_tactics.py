"""Compare one theorem at a time so every success gets its own audit and replay.

Run in the installed CLI's retained proofs/lean directory. Reuse Subject.Extraction
and leave the original proof, checker, .olean and transcripts untouched.
"""
import json
import re
import subprocess
import sys
import time
from pathlib import Path

LADDERS = ("fixed_vrml", "vrml")
SIMP = "simp_all (config := { failIfUnchanged := false })"
SCALAR_SIMP = f"{SIMP} [scalar_tac_simps]"
# 'first' rolls back the traces of unsuccessful branches. Keep the independent
# Mathlib fallback visible, including when it matches Vermilion exactly.
GRIND_FIRST = 'first | (trace "CONTROL grind"; grind)'
GRIND_NLINARITH = f'{GRIND_FIRST} | (trace "CONTROL nlinarith"; nlinarith)'


def retry_after_simp(simp):
    return (f'{GRIND_FIRST} | (trace "CONTROL simp_omega"; {simp} <;> omega)'
            f' | (trace "CONTROL simp_grind"; {simp} <;> grind)')


COMBINATIONS = {
    "simp_omega": f"{SIMP} <;> omega",
    "scalar_omega": f"{SCALAR_SIMP} <;> omega",
    "nlinarith": "nlinarith",
    "grind_simp": retry_after_simp(SIMP),
    "grind_scalar": retry_after_simp(SCALAR_SIMP),
    "grind_nlinarith": GRIND_NLINARITH,
    "grind_mixed": (f'{GRIND_NLINARITH} | (trace "CONTROL simp_grind"; {SIMP} <;> grind)'
                    f' | (trace "CONTROL simp_nlinarith"; {SIMP} <;> nlinarith)'),
}


def require(ok, message):
    if not ok:
        raise SystemExit(message)


def run(*args, allow_failure=False):
    start = time.monotonic()
    proc = subprocess.run(["timeout", "120", "lake", "env", *args], text=True,
                          stdout=subprocess.PIPE, stderr=subprocess.STDOUT)
    elapsed = time.monotonic() - start
    if proc.returncode and not (allow_failure and proc.returncode == 1):
        raise SystemExit(f"{args} failed ({proc.returncode})\n{proc.stdout}")
    return proc.returncode, proc.stdout, elapsed


def exhausted(tactic, text):
    if tactic in ("simp_omega", "scalar_omega"):
        return text.startswith("omega could not prove the goal:\n")
    if tactic in ("grind", "grind_simp", "grind_scalar"):
        return text.startswith("`grind` failed\n") and "[grind] Goal diagnostics" in text
    if tactic in ("nlinarith", "grind_nlinarith", "grind_mixed"):
        return text.startswith("linarith failed to find a contradiction\n") and "\n⊢ False" in text
    if tactic in LADDERS:
        return text.startswith("vrml: no ladder rung closed the goal (tried [") and text.endswith("])")
    return False


def diagnostics(module, output, status=0, tactic=None):
    # Only a specific solver failure in the comparison module counts as OPEN.
    # Malformed JSON, mixed errors, warnings and timeouts must fail CI.
    try:
        messages = [json.loads(line) for line in output.splitlines()]
    except json.JSONDecodeError as exc:
        raise SystemExit(f"{module}: invalid Lean transcript ({exc})\n{output[-1500:]}") from exc
    require(messages and status in (0, 1), f"{module}: missing transcript or bad exit {status}")
    errors = []
    for msg in messages:
        require(isinstance(msg, dict) and msg.get("fileName") == f"{module}.lean"
                and isinstance(msg.get("data"), str), f"{module}: malformed Lean diagnostic {msg}")
        text = msg["data"]
        if msg.get("severity") == "information":
            continue
        require(msg.get("severity") == "error" and exhausted(tactic, text),
                f"{module}: unexpected Lean diagnostic (exit={status})\n{msg}")
        errors.append(text)
    require(bool(errors) == (status == 1), f"{module}: inconsistent exit={status}\n{output}")
    return messages, errors


def residuals(source, messages, name):
    # Audit.lean logs each complete local context and target before dispatch.
    line, = [i for i, s in enumerate(source.splitlines(), 1)
             if s == f'  verificable_goals "{name}" => hax_mvcgen']
    goals = [m["data"] for m in messages
             if m["severity"] == "information" and m["pos"]["line"] == line and "⊢ " in m["data"]]
    counts = [s for m in messages for s in m["data"].splitlines()
              if s.startswith(f"VERIFICABLE GOALS {name} ")]
    require(goals and counts == [f"VERIFICABLE GOALS {name} {len(goals)}"],
            f"{name}: inconsistent goal evidence")
    return goals


def build_fixed_ladder():
    # Undo only the ordering patch on a separate module. Both ladders still
    # use the same pinned non-SMT dependencies and generated extraction.
    source = Path("FixedObligations.lean")
    source.write_bytes(Path("Vermilion/Obligations.lean").read_bytes())
    patch = Path(__file__).with_name("heuristics.patch")
    subprocess.run(["patch", "-R", "-f", "-s", "-F", "0", source],
                   input=patch.read_bytes(), check=True)
    obj = Path(".lake/build/lib/lean/FixedObligations.olean")
    obj.unlink(missing_ok=True)
    run("lean", "-DwarningAsError=true", "-o", obj, source)


def variant(header, proof, tactic, count):
    if tactic == "fixed_vrml":
        require(header.count("import Vermilion.Obligations\n") == 1, "unexpected ladder import")
        header = header.replace("import Vermilion.Obligations\n", "import FixedObligations\n")
        tactic = "vrml"
    if tactic != "vrml":
        header = header.replace("import Vermilion.Obligations\n", "")
        header = header.replace("set_option trace.vrml.ladder true\n", "")
        require("Vermilion" not in header, "unexpected baseline import")
    if tactic in COMBINATIONS:
        # Leave the CLI's normalization and goal logger intact. Its skip mode
        # hands those exact goals to a separate, ordinary Lean tactic.
        if tactic in ("nlinarith", "grind_nlinarith", "grind_mixed"):
            header = header.replace("import Hax\n", "import Hax\nimport Mathlib.Tactic.Linarith\n")
        macro = f'macro "ci_control" : tactic => `(tactic| ({COMBINATIONS[tactic]}))\n'
        header = header.replace("namespace subject", macro + "namespace subject")
        closer = 'using "skip"\n  ' + ("all_goals " if count != 1 else "") + "ci_control"
    else:
        closer = f'using "{tactic}"'
    require(proof.count('using "vrml"') == 1, "unexpected CLI proof")
    return header + proof.replace('using "vrml"', closer) + "end subject\n"


def compare(name, tactic, source, check, original_goals):
    module = f"Compare_{name}_{tactic}"
    path = Path(module + ".lean")
    path.write_text(source)
    obj = Path(".lake/build/lib/lean") / (module + ".olean")
    obj.unlink(missing_ok=True)
    status, output, prove = run("lean", "--json", "-DwarningAsError=true", "-o", obj, path,
                                allow_failure=True)
    messages, errors = diagnostics(module, output, status, tactic)
    require(residuals(source, messages, name) == original_goals, f"{module}: changed goals")
    stats = f"target={name} tactic={tactic} goals={len(original_goals)} lean_s={prove:.3f}"
    if errors:
        print(f"{module}: first solver diagnostic (an open goal does not imply a counterexample)")
        print(errors[0].partition("\n[grind] Goal diagnostics")[0])
        print(f"{stats} result=open solver_errors={len(errors)} audit=skipped replay=skipped", flush=True)
        return False

    prefix = "[vrml.ladder] discharged by " if tactic in LADDERS else "CONTROL "
    rungs = [s.removeprefix(prefix) for m in messages for s in m["data"].splitlines()
             if s.startswith(prefix)]
    traced = tactic in LADDERS or tactic.startswith("grind_")
    require(len(rungs) == (len(original_goals) if traced else 0)
            and all(r.isidentifier() and r != "smt" for r in rungs),
            f"{module}: inconsistent ladder trace")
    audit = Path(f"Check_{module}.lean")
    audit.write_text(check.replace("import VerificableProof\n", f"import {module}\n"))
    _, checked, audit_time = run("lean", "-DwarningAsError=true", audit)
    records = [s for s in checked.splitlines() if s.startswith("VERIFICABLE CHECKED ")]
    require(len(records) == 1 and records[0].startswith(f"VERIFICABLE CHECKED subject.{name}.spec.proof "),
            checked)
    _, replayed, replay_time = run("leanchecker", "-v", module)
    require(replayed.strip() == f"replaying {module}", replayed)
    print(records[0], replayed.strip(), sep="\n")
    for i, rung in enumerate(rungs, 1):
        if rung != "grind":
            print(f"{name} {tactic} closed goal {i}/{len(rungs)} with {rung}")
    print(f"{stats} result=verified rungs={','.join(rungs) or '-'} "
          f"audit_s={audit_time:.3f} replay_s={replay_time:.3f}", flush=True)
    return True


def main(names):
    source = Path("VerificableProof.lean").read_text()
    cli, _ = diagnostics("VerificableProof", Path("../../messages.log").read_text())
    header, *proofs, end = re.split(r"(?=^theorem |^end subject$)", source, flags=re.M)
    imports, *checks = Path("Check.lean").read_text().split("\n\n")
    require(names and end.strip() == "end subject" and imports.startswith("import VerificableProof\n"),
            "unexpected CLI proof or audit format")
    build_fixed_ladder()
    print("Wall seconds per lake env command. lean_s includes imports, hax_mvcgen and discharge. "
          "Extraction and dependency builds are shared. Timings are informational.", flush=True)
    for name in names:
        goals = residuals(source, cli, name)
        proof, = [p for p in proofs if f'verificable_goals "{name}"' in p]
        check, = [c for c in checks if f"Verificable.audit `subject.{name} " in c]
        # Run every selected control independently, even after one succeeds.
        nonlinear = name in ("added_cells", "savings", "bulk_savings")
        controls = COMBINATIONS if nonlinear else ("simp_omega", "scalar_omega", "nlinarith")
        for tactic in ("grind", *controls, *LADDERS):
            if tactic in COMBINATIONS:
                print(f"{tactic} runs {COMBINATIONS[tactic]}", flush=True)
            script = variant(header, proof, tactic, len(goals))
            verified = compare(name, tactic, script, imports + "\n\n" + check + "\n", goals)
            if tactic == "fixed_vrml":
                require(verified == (name not in ("added_cells", "savings")),
                        f"{name}: fixed ladder result changed, review the documented comparison")
            if tactic == "vrml" or (tactic == "grind" and not nonlinear):
                require(verified, f"{name}: expected {tactic} to close the proof")


if __name__ == "__main__":
    main(sys.argv[1:])
