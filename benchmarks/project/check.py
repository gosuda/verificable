"""Check evidence and recalculate per-run totals without downloading or running Rust."""

import argparse
import json
from pathlib import Path

from measure import FUNCTION, HERE, LIMITS, PLAN, SAMPLE, digest, require


def check_proofs(original, mutant):
    proof, control = original["proof"], mutant["proof"]
    require(proof["contract_obligations"] == control["contract_obligations"] == 1,
            "unexpected hax obligation count")
    require(original["item_sha256"] == SAMPLE["isolated_item_sha256"]
            and mutant["item_sha256"] != original["item_sha256"], "wrong subject")
    for key in ("specs_sha256", "obligations_sha256"):
        require(proof[key] == control[key], "changed specification or obligations")
    for key in ("source_sha256", "funs_sha256"):
        require(proof[key] != control[key], "missing negative control")
    theorem, = proof["theorems"]
    require(proof["status"] == "verified"
            and proof["verified"] is True and proof["file_verified"] is True
            and proof["kernel_replays"] == ["Correspondence", "Check", "VerificableProof"]
            and proof["replayed"] == 1 and theorem["name"] == f"subject.{FUNCTION}.spec.proof"
            and theorem["target"] == FUNCTION and theorem["mode"] == "contracts"
            and theorem["precondition"] == {"status": "absent"}
            and theorem["goals"] == proof["goals"] == 0 and theorem["closed_by"] == "hax_mvcgen"
            and not proof["rungs"], "missing unconditional replay")
    require(theorem["correspondence"] == {
        "body": f"Verificable.Source.{FUNCTION}.body_eq",
        "post": f"Verificable.Source.{FUNCTION}.post_eq",
        "spec": f"subject.{FUNCTION}.spec.correspondence",
        "pre": None, "layout": None,
    } and sorted(theorem["axioms"]) == ["Classical.choice", "Quot.sound", "propext"],
        "unexpected source correspondence or axiom")
    require(control["status"] == "open_goals" and control["replayed"] == 0
            and control["verified"] is False and control["file_verified"] is False
            and not control["theorems"] and not control["kernel_replays"]
            and control["goals"] == 1, "control did not leave a goal open")
    obligation, = control["open_goals"]["obligations"]
    require(control["open_goals"]["origin"] == "local" and obligation["kind"] == "spec"
            and obligation["path"] == [FUNCTION] and not obligation["precondition_sites"]
            and not obligation["via"]
            and obligation["target"] == FUNCTION and obligation["declaration"] == theorem["name"],
            "wrong open obligation")


def check_tests(run):
    good, bad = run["original"], run["mutant"]
    require(good["link_comparisons"] == bad["link_comparisons"] == 20
            and good["flag_inputs"] == bad["flag_inputs"] == 256
            and good["flag_mismatches"] == 0 and bad["flag_mismatches"] == 128
            and good["flag_test"] == "ok" and bad["flag_test"] == "FAILED", "broken link")
    # Each row gives total inputs, expected matches and extra matches from bit 0.
    expected = {
        "check_casing_option": (2**7, 1, 2**7 - 1),
        "check_override_casing_option": (2 * 2**10, 2**3 + 2**7, 2**10 - 2**3),
        "check_casing_insensitive_option": (2**7, 2**7, 0),
        "check_casing_insensitive_option_hard": (128, 52 - 2, 0),
    }
    require(good["cases"].keys() == bad["cases"].keys() == expected.keys()
            == SAMPLE["tests"].keys(), "missing selected test")
    for name, (inputs, matches, extra) in expected.items():
        for variant, wrong in ((good, 0), (bad, extra)):
            status = "FAILED" if wrong else "ok"
            require(variant["cases"][name] == {
                "example": status, "property": status, "inputs": inputs, "expected": matches,
                "matched": matches + wrong, "mismatches": wrong,
            }, f"unexpected outcome for {name}")
    pbt = good["pbt"]
    require(pbt["inputs"] == LIMITS["pbt_cases"] and pbt["status"] == "passed"
            and not pbt["exhaustive"] and pbt["filtered"] == 0
            and pbt["attempts"] == pbt["duplicates"] + pbt["inputs"], "incomplete PBT")
    control = bad["pbt"]
    require(control["status"] == control["replay_status"] == "failed"
            and control["attempts"] == control["inputs"] == 1
            and control["duplicates"] == control["filtered"] == 0 and not control["exhaustive"]
            and control["failure"] == {
                "input": {"enum_value": "0", "flag_value": "false"},
                "result": "1", "kind": "ensures_violated", "replay": "v1-0000",
            }, "missing reproducible witness")


def check(run):
    baseline = PLAN["before_conversion"]
    for field in ("suites", "rust_files", "rust_lines"):
        require(run[field] == baseline[field], f"baseline changed for {field}")
    preview = run["preview"]
    selected = preview["selected"]
    automatic = preview["summary"]
    require(automatic["discovered"] == run["suites"]["tests/regex_options.rs"]["passed"]
            == sum(automatic["actions"].values())
            and automatic["actions"]["suggest"] == 41 and automatic["actions"]["hold"] == 4
            and automatic["applied"] == automatic["actions"]["convert"] == 0
            and selected.keys() == SAMPLE["tests"].keys()
            and all(row["action"] == "suggest" and row["line"] == SAMPLE["tests"][name][0] + 1
                    for name, row in selected.items()),
            "unexpected automatic results")
    context = run["in_context"]
    require(context.keys() == SAMPLE["functions_in_src_lib_rs"].keys()
            and all(row["status"] == "input_error" and "globs and macro imports" in row["reason"]
                    for row in context.values()),
            "unexpected in-context proof result")
    check_tests(run)
    check_proofs(run["original"], run["mutant"])
    metrics = run["metrics"]
    exits = {stage: 0 for stage in (
        "download", "fetch", "cold_build", "warm_build", "original", "preview",
        "original_examples", "original_cases", "original_proof"
    )}
    exits.update(dict.fromkeys(context, 2), original_pbt=6, mutant_examples=101,
                 mutant_cases=101, mutant_pbt=7, replay=7, mutant_proof=1)
    require({k: v["exit"] for k, v in metrics.items()} == exits
            and all(v["wall_ms"] > 0 and v["max_rss_bytes"] > 0 for v in metrics.values()),
            "unexpected command result or missing measurement")
    require(run["setup_ms"] >= metrics["download"]["wall_ms"] + metrics["fetch"]["wall_ms"],
            "setup excludes download or dependency fetch")
    for stage in ("original_proof", "mutant_proof"):
        require(0 <= metrics[stage]["dependency_gap_ms"] < metrics[stage]["wall_ms"],
                "inconsistent Lake dependency interval")


def summarize(data):
    require(data["plan_sha256"] == digest((HERE / "plan.json").read_bytes()), "plan changed")
    runs = data["runs"]
    require(len(runs) == LIMITS["confirmation_runs"], "wrong number of runs")
    for run in runs:
        check(run)
        for key in ("host", "verificable_sha256", "suites", "preview", "in_context",
                    "original", "mutant"):
            require(run[key] == runs[0][key], f"repeated runs differ for {key}")
    first = runs[0]
    original, mutant = first["original"], first["mutant"]
    cases = original["cases"]
    return {
        "tests": {
            "discovered": sum(sum(row.values()) for row in first["suites"].values()),
            "eligible": first["preview"]["summary"]["discovered"],
            "selected": len(SAMPLE["tests"]), "attempted": len(first["preview"]["selected"]),
            "converted": len(cases), "automatic": first["preview"]["summary"]["applied"],
            "agent_assisted": len(cases), "manual": 0,
            "built": len(cases), "executed": sum(row["inputs"] > 0 for row in cases.values()),
            "match_checks": sum(row["inputs"] for row in cases.values()),
            "expected_matches": sum(row["expected"] for row in cases.values()),
            "mutant_mismatches": sum(row["mismatches"] for row in mutant["cases"].values()),
            "tests_proved": 0,
        },
        "functions": {
            "selected": len(SAMPLE["functions_in_src_lib_rs"]),
            "attempted": len(first["in_context"]),
            "in_context_unsupported": len(first["in_context"]),
            "in_context_verified": 0, "isolated_verified": original["proof"]["replayed"],
            "contract_obligations": original["proof"]["contract_obligations"],
            "unsupported_after_isolation": len(first["in_context"]) - original["proof"]["replayed"],
            "partial": 0, "open": 0, "timed_out": 0, "skipped": 0, "tool_error": 0,
            "residual_goals": original["proof"]["goals"], "models": 0,
        },
        "pbt": {"seed": LIMITS["pbt_seed"], "budget": LIMITS["pbt_cases"], **original["pbt"]},
        "control": {
            "seeded_faults": LIMITS["mutants"], "open_goals": mutant["proof"]["goals"],
            "replayed_theorems": mutant["proof"]["replayed"],
            "examples_failed": sum(c["example"] == "FAILED" for c in mutant["cases"].values()),
            "properties_failed": sum(c["property"] == "FAILED" for c in mutant["cases"].values()),
            "pbt": mutant["pbt"],
        },
        "confirmed_upstream_defects": 0,
        "setup_ms": [r["setup_ms"] for r in runs],
        "stage_sum_ms": [
            round(r["setup_ms"] + sum(v["wall_ms"] for k, v in r["metrics"].items()
                                      if k not in ("download", "fetch")), 3)
            for r in runs
        ],
        "wall_ms": {k: [r["metrics"][k]["wall_ms"] for r in runs] for k in first["metrics"]},
        "dependency_gap_ms": {
            k: [r["metrics"][k]["dependency_gap_ms"] for r in runs]
            for k in ("original_proof", "mutant_proof")
        },
        "max_rss_bytes": [max(v["max_rss_bytes"] for v in r["metrics"].values()) for r in runs],
    }


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("path", nargs="?", type=Path, default=HERE / "results.json")
    path = parser.parse_args().path
    print(json.dumps(summarize(json.loads(path.read_bytes())), indent=2))
