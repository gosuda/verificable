"""Fail closed on missing goals, changed tactics and non-proof diagnostics."""
import json
import re

from arms import (CASES, CLI_FLAGS, GROUPS, HERE, WATCHDOG, budget, deviations, digest, inputs,
                  ladders, require, schedule, scripts, sources, subject)

LADDER = ("grind omega simp_all simp_omega simp_grind simp_disch_omega split_ifs "
          "split_ifs_hyps split_clip_ifs guard_split clip_nlinarith nlinarith "
          "simp_nlinarith scalar_saturate").split()
UPSTREAM = [n for n in LADDER if n not in ("simp_grind", "simp_nlinarith")]
# Digests of the complete sorted runtime (name, cap, Lean syntax) multisets.
PATCHED_PLAN = "401123585eb1bfe3d115e99081158a8ffd832bd76d694cba93b1a5c5764188d7"
UPSTREAM_PLAN = "8183890eb7686518478d9276a6a45ae2f656dbcde5b458c504ae9b76ac031e6f"
# Generated modules from the pinned CLI, including the hax definitions,
# specification, statement template, source equalities, proof and audit.
MODULES = {
    "tuning": "77b4b65559d0666f3884f8baad93afdb664db8260d17535650a37391f7adbd6f",
    "held_out": "da8194f84abe699a73efbf44a6e921155a5f0d64168496b9b3c3de2412ff0f0c",
    "controls": "cdac8cb4fbd716e49e68abaa5ef1cb4779c20c8429de3eb1df94ef1496138a0a",
}
LEAN = "611c117bfaf7b7ae1cfcf246ce6fba31e8f509e9"
HAX = "c11a456ec29ac39154cd5e98bc5a9dab26496b39"
TIMEOUT = "order: goal heartbeat limit reached"
AXIOMS = ["propext", "Classical.choice", "Quot.sound"]
PLAN_ERROR = "changed tactic multiset, settings or limit"


def positive(n):
    return type(n) is int and n > 0


def audit(name):
    fn = f"subject.{name}"
    proof = fn + ".spec.proof"
    return [f"'{proof}' depends on axioms: [{', '.join(AXIOMS)}]",
            f"VERIFICABLE CHECKED {proof} {','.join(AXIOMS)}",
            f"VERIFICABLE SPEC {fn}", f"VERIFICABLE CORRESPONDENCE {fn}"]


def exhaustion(names):
    return "vrml: no ladder rung closed the goal (tried [" + ", ".join(names) + "])"


def messages(source, log, module, names):
    # One declaration can have several identically named vc2.h_fail goals.
    # Bind the full ordered list to its theorem and source locations.
    lines = source.splitlines()
    data = {}
    locations = {}
    for name in names:
        line = lines.index(f'  verificable_goals "{name}" => hax_mvcgen') + 1
        require(lines[line - 4].startswith(f"theorem {name}.spec.proof "), "wrong statement")
        locations.update({(line, 2): (name, "goal"), (line + 1, 10): (name, "discharge"),
                          (line - 3, 0): (name, "record")})
        data[name] = {"goals": [], "errors": [], "closed": [], "events": [], "records": []}
    for line in log.splitlines():
        msg = json.loads(line)
        require(msg["fileName"] == module + ".lean" and msg["isSilent"] is False,
                "unexpected Lean message")
        pos = msg["pos"]
        name, kind = locations.get((pos["line"], pos["column"]), (None, None))
        require(name in data, "unexpected Lean location")
        row, text = data[name], msg["data"]
        if kind != "record":
            stop = pos["line"] + int(kind == "goal")
            require(msg["endPos"] == {"line": stop, "column": 16}, "unexpected diagnostic range")
        if msg["severity"] == "error":
            require(kind == "discharge" and msg["kind"] == "[anonymous]", "unrelated error")
            row["errors"].append(" ".join(text.split()))
            continue
        require(msg["severity"] == "information", "unexpected warning or diagnostic")
        if kind == "discharge":
            require(msg["kind"] == "trace", "unexpected tactic output")
            for entry in text.splitlines():
                if match := re.fullmatch(r"\[vrml\.ladder\] discharged by ([a-z_]+)", entry):
                    row["closed"].append(match[1])
                else:
                    require(re.fullmatch(r"\[vrml\.ladder\] scalar_saturate: [0-9]+ bounded foralls, "
                                         r"[0-9]+ len pins, [0-9]+ occurring indices", entry),
                            "unexpected trace")
        elif kind == "goal":
            require("⊢ " in text and msg["kind"] == "[anonymous]", "malformed goal")
            row["goals"].append(text)
        else:
            require(msg["kind"] == "[anonymous]" and msg["endPos"] is None, "malformed record")
            for entry in text.splitlines():
                if entry.startswith("ORDER "):
                    row["events"].append(json.loads(entry[6:]))
                else:
                    row["records"].append(entry)
    for name, row in data.items():
        n = len(row["goals"])
        expected = [f"VERIFICABLE GOALS {name} {n}"]
        if not row["errors"]:
            expected.append(f"VERIFICABLE CLOSED {name} hax_mvcgen 1 {n} vrml")
        require(n == GROUPS[CASES[name]][name] and row["records"] == expected
                and len(row["closed"]) + len(row["errors"]) == n, f"missing evidence for {name}")
    return data


def original(record, split):
    require(record["split"] == split and positive(record["ns"])
            and record["rust"] == digest(inputs()[split]), f"wrong CLI input for {split}")
    modules = record["modules"]
    require(digest(json.dumps(modules, sort_keys=True)) == MODULES[split]
            and digest(record["proof"]) == modules["VerificableProof.lean"]
            and digest(record["check"]) == modules["Check.lean"], "generated modules changed")
    names = [k for k in GROUPS[split] if k != "timeout"]
    data = messages(record["proof"], record["messages"], "VerificableProof", names)
    require(all(not d["events"] for d in data.values()), "instrumented CLI baseline")
    opened = [name for name in names if data[name]["errors"]]
    result = record["cli"]
    require(record["exit"] == result["exit_code"] == int(bool(opened))
            and result["verified"] is (not opened) and result["file_verified"] is (not opened)
            and [t["name"] for t in result["targets"]] == names
            and not result["excluded"] and not result["blockers"], "wrong CLI status or scope")
    require(result["version"] == "0.7.0" and result["scope"] == "file"
            and result["edition"] == "2024" and all(t["mode"] == "contracts"
            and t["name"] == t["extracted"] for t in result["targets"]), "wrong CLI target")
    fresh = result["incremental"]
    n = 0 if opened else len(names)
    unit = {"method": "lean", "name": ",".join(names), "status": "bypassed"}
    require(fresh["mode"] == "refresh" and fresh["reused"] == fresh["reused_theorems"] == 0
            and fresh["bypassed"] == 1 and fresh["stored"] == fresh["executed"] == 0
            and fresh["units"] == [unit] and fresh["truncated"] is False
            and fresh["replayed_now"] == result["replayed"] == len(result["theorems"]) == n,
            "expected fresh CLI evidence")
    logs = record["logs"]
    require(logs["lean"].strip() == LEAN and f"commit={HAX}" in logs["hax"].splitlines()
            and "version=0.5.1" in logs["hax"].splitlines(), "tool versions changed")
    related = [f"VERIFICABLE RELATED subject.{name}{part}" for name in names
               for part in (["", ".post"] if name == "valid_length" else ["", ".pre", ".post"])]
    require(logs["correspondence"].splitlines() == related, "missing source equalities")
    if opened:
        require(result["status"] == "open_goals" and result["error"]["kind"] == "open_goals"
                and result["error"]["stage"] == "prove" and result["rungs"] == []
                and set(logs) == {"lean", "hax", "correspondence"}
                and [x["target"] for x in result["open_goals"]["obligations"]] == opened
                and all(e in (exhaustion(LADDER), exhaustion(promote(LADDER)))
                        for name in opened for e in data[name]["errors"]), "unexpected CLI failure")
    else:
        require(result["rungs"] == [n for k in names for n in data[k]["closed"]], "CLI trace changed")
        for name, theorem in zip(names, result["theorems"], strict=True):
            require(theorem["name"] == f"subject.{name}.spec.proof"
                    and theorem["goals"] == len(data[name]["goals"])
                    and theorem["axioms"] == AXIOMS and theorem["closed_by"] == "vrml",
                    "inconsistent original theorem")
        require(result["status"] == "verified" and logs["audit"].splitlines()
                == [s for name in names for s in audit(name)]
                and logs["correspondence-replay"].splitlines() == ["replaying Correspondence"]
                and logs["spec-replay"].splitlines() == ["replaying Check"]
                and logs["replay"].splitlines() == ["replaying VerificableProof"],
                "incomplete original audit or replay")
    return data


def promote(plan):
    return ["nlinarith", *[n for n in plan if n != "nlinarith"]]


def validate_plan(event, case, arm):
    require(event["total"] == budget(case) * 1000 and event["declaration"] == 4_000_000_000,
            "changed total or declaration limit")
    plan = event["rungs"]
    signature = digest(json.dumps(sorted(plan), separators=(",", ":")))
    require(signature == (UPSTREAM_PLAN if arm == "upstream" else PATCHED_PLAN),
            PLAN_ERROR)
    hint = event["hint"]
    require(hint is None if arm == "upstream" else type(hint) is bool, "missing feature")
    expected = UPSTREAM if arm == "upstream" else LADDER
    if arm == "adaptive" and hint:
        expected = promote(expected)
    require([name for name, _ in plan] == expected, "wrong permutation")
    return expected


def evaluate(case, arm, event, attempts):
    order = validate_plan(event, case, arm)
    left = event["total"]
    require(0 < len(attempts) <= len(order), "missing or extra attempts")
    for i, entry in enumerate(attempts):
        cap = event["rungs"][i][1][0]
        limit = min(left, cap)
        spent = entry["heartbeats"]
        require(entry["attempt"] == order[i] and entry["limit"] == limit and limit > 0,
                "wrong attempt or effective limit")
        require(positive(spent) and positive(entry["ns"]), "missing cost")
        status = entry["status"]
        require(status in ("failed", "closed", "timeout", "overrun")
                and (spent > limit) == (status in ("timeout", "overrun")), "invalid heartbeat status")
        left = max(0, left - spent)
        if status == "closed":
            require(i + 1 == len(attempts), "attempt after first success")
            return entry["attempt"], None
    if left == 0:
        return None, TIMEOUT
    require(len(attempts) == len(order), "ladder stopped early")
    return None, exhaustion(order)


def verify_trial(row, setup, originals, matching):
    case, arm = row["case"], row["arm"]
    name = subject(case)
    proof, check = scripts(setup["proof"], setup["check"], name, budget(case))
    require(row["proof"] == digest(proof) and row["check"] == digest(check),
            "proof or audit changed")
    result = row["prove"]
    require(row["watchdog_s"] == WATCHDOG and positive(result["ns"]), "changed proof watchdog")
    data = messages(proof, result["log"], "Trial", [name])[name]
    require(data["goals"] == originals[name]["goals"], "hax_mvcgen goals changed")
    require(result["exit"] == int(bool(data["errors"])), "unexpected prover exit")
    if not data["errors"]:
        review = row["audit"]
        require(review["exit"] == 0 and positive(review["ns"])
                and review["log"].splitlines() == audit(name), "missing audit")
        require(len(row["replay"]) == 3, "missing kernel replay")
        for replay, module in zip(row["replay"], ("Correspondence", "Review", "Trial")):
            require(replay["exit"] == 0 and positive(replay["ns"])
                    and replay["log"].splitlines() == ["replaying " + module], "bad kernel replay")
    else:
        require("audit" not in row and "replay" not in row, "credited an incomplete proof")

    groups = []
    for event in data["events"]:
        if "goal" in event:
            groups.append((event, []))
        else:
            require(groups and "attempt" in event, "attempt without a goal")
            groups[-1][1].append(event)
    require(len(groups) == len(data["goals"]), "unmatched residual goal")
    goals, closed, errors = [], [], []
    for i, (event, attempts) in enumerate(groups, 1):
        key = f"{case}/{i}"
        # On this corpus vrml_norm preserves every displayed hax_mvcgen goal.
        # Compare the closed expression hash as well as the full local context.
        require(event["goal"] == data["goals"][i - 1], "normalized statement changed")
        require(isinstance(event["expression"], str) and event["expression"].isdecimal(),
                "missing closed expression hash")
        signature = event["goal"], event["expression"]
        require(matching.setdefault(key, signature) == signature, "different normalized goals")
        if arm != "upstream":
            require(matching.setdefault(key + "/hint", event["hint"]) == event["hint"],
                    "different goal features")
        winner, error = evaluate(case, arm, event, attempts)
        if error:
            errors.append(error)
        else:
            closed.append(winner)
        goals.append({"id": key, "feature": event["hint"], "normalized": event["goal"],
                      "expression": event["expression"], "declaration": event["declaration"],
                      "rungs": event["rungs"], "total": event["total"], "attempts": attempts,
                      "first_success": winner, "heartbeats": sum(a["heartbeats"] for a in attempts),
                      "ns": sum(a["ns"] for a in attempts),
                      "status": "closed" if winner else "timeout" if error == TIMEOUT else "open"})
    require(sum(g["ns"] for g in goals) <= result["ns"], "attempt times exceed proof time")
    require(sum(g["heartbeats"] for g in goals) <= goals[0]["declaration"],
            "attempt costs exceed declaration limit")
    require(data["closed"] == closed and data["errors"] == errors, "ladder diagnostics disagree")
    if arm == "adaptive" and case != "timeout":
        require(closed == originals[name]["closed"] and errors == originals[name]["errors"],
                "instrumentation changed the adaptive result")
    if case == "timeout":
        require(all(g["status"] == "timeout" and g["attempts"][-1]["status"] == "timeout"
                    for g in goals), "missing Lean heartbeat exception")
    elif case == "off_by_one":
        require(any(g["status"] == "open" for g in goals), "false contract did not stay open")
    status = "verified" if not errors else "timeout" if TIMEOUT in errors else "open"
    return {"case": case, "split": CASES[case], "arm": arm, "round": row["round"],
            "proof_ns": result["ns"], "status": status, "goals": goals,
            "audit_ns": None if errors else row["audit"]["ns"],
            "replay_ns": None if errors else sum(r["ns"] for r in row["replay"]),
            "kernel": "skipped" if errors else "replayed"}


def verify_control(row, label, source, reference, setup, originals, matching):
    build, trial = row["build"], row["trial"]
    require(row["control"] == label and build["sha256"] == digest(source)
            and build["exit"] == 0 and positive(build["ns"]) and not build["log"], "wrong control build")
    require(trial["case"] == "increment" and trial["arm"] == "identity"
            and trial["round"] == 0 and trial["prove"]["exit"] == 0, "wrong control trial")
    try:
        verify_trial(trial, setup, originals, matching)
    except ValueError as exc:
        if str(exc) != PLAN_ERROR:
            raise
    else:
        raise ValueError(f"accepted {label}")
    # Confirm the rejection was for the intended change on every goal.
    proof, _ = scripts(setup["proof"], setup["check"], "increment", budget("increment"))
    data = messages(proof, trial["prove"]["log"], "Trial", ["increment"])["increment"]
    events = data["events"]
    require(len(events) == 2 * len(reference["goals"])
            and data["closed"] == ["grind"] * len(reference["goals"]), "incomplete control")
    for i, goal in enumerate(reference["goals"]):
        event, attempt = events[2 * i:2 * i + 2]
        if label == "missing_rung":
            plan = [r for r in goal["rungs"] if r[0] != "simp_grind"]
        else:
            plan = [[n, [49999000 if limit == 50000000 else limit, text]]
                    for n, (limit, text) in goal["rungs"]]
        require(event["rungs"] == plan and event["goal"] == goal["normalized"]
                and event["hint"] is goal["feature"] and event["expression"] == goal["expression"]
                and event["total"] == goal["total"] and event["declaration"] == goal["declaration"]
                and attempt["attempt"] == "grind" and attempt["status"] == "closed"
                and positive(attempt["ns"]) and positive(attempt["heartbeats"])
                and attempt["heartbeats"] <= attempt["limit"]
                and attempt["limit"] == plan[0][1][0], "wrong control change")


def validate(records):
    header, *rest = records
    require(header["format"] == 1 and header["inputs"] == sources()
            and header["cli_flags"] == CLI_FLAGS, "inputs or CLI options changed")
    tools = header["tools"]
    require(header["platform"][0] in ("darwin", "linux") and len(header["platform"]) == 2,
            "unexpected host platform")
    require(tools["lean"] == LEAN and tools["cargo"].startswith("cargo 1.100.1 ")
            and tools["cli"] == "verificable 0.7.0" and "739adecd4" in tools["nightly"],
            "unexpected toolchain")
    require(header["tests"] == [f"test {name} ... ok" for name in
            ("capacity_boundaries", "counterexample", "square_differences")], "Rust controls missing")
    arms = ladders()
    controls = deviations(arms["identity"])
    expected_runs = list(schedule())
    stop = len(GROUPS) + 1 + len(expected_runs)
    require(len(rest) == stop + len(controls), "unmatched runs")
    setups = dict(zip(GROUPS, rest))
    originals = {}
    for split, setup in setups.items():
        originals.update(original(setup, split))
    require(originals["off_by_one"]["errors"] and
            not any(originals[n]["errors"] for n in GROUPS["tuning"]), "bad CLI controls")
    builds = rest[len(GROUPS)]["builds"]
    for arm, source in {"Meter": (HERE / "Meter.lean").read_text(), **arms}.items():
        result = builds[arm]
        require(result["exit"] == 0 and not result["log"] and result["sha256"] == digest(source)
                and positive(result["ns"]), "unexpected module build")
    matching, trials = {}, []
    for row, expected in zip(rest[len(GROUPS) + 1:stop], expected_runs, strict=True):
        require((row["round"], row["case"], row["arm"]) == expected, "unmatched run or wrong order")
        setup = setups[CASES[subject(row["case"])]]
        trials.append(verify_trial(row, setup, originals, matching))
    for row, (label, source) in zip(rest[stop:], controls.items(), strict=True):
        verify_control(row, label, source, trials[0], setups["tuning"], originals, matching)
    return trials
