//! Validate the combined report against the reports it wraps. Each method
//! counts different things. Never add their counts to produce a verdict.
pub(super) const REPORT: &str = r##"order = (7, 124, 3, 2, 1, 8, 6, 0)
statuses = {0: "verified", 1: "open_goals", 2: "input_error", 3: "tool_error",
            6: "tested", 7: "failed", 8: "incomplete", 124: "timeout"}
methods = {"proof": "lean", "property": "pbt", "simulation": "dst", "fault": "fault", "mutation": "mutate"}
fields = ("passed", "failed", "incomplete", "skipped")

def exit_code(row):
    code = row["exit_code"]
    require(number(code) and code in order)
    return code

def cargo_result(row):
    code = exit_code(row)
    status = {0: "passed", 7: "failed", 3: "tool_error", 124: "timeout"}[code]
    require(row["status"] == status and number(row["elapsed_ms"]))
    hint = cause(row, code == 3)
    if code in (0, 7):
        require(number(row["tests"]) and number(row["ignored"]) and "reason" not in row)
        failures(row["failed_tests"], row["tests"], code == 7)
        hint = f' | tests: {row["tests"]} | ignored: {row["ignored"]} | failed: {len(row["failed_tests"])}'
    else:
        require(text(row["reason"]) and not any(k in row for k in ("tests", "ignored", "failed_tests")))
    return code, f'Cargo tests: {status.replace("_", " ")} ({row["elapsed_ms"]} ms){hint}'

def simulation(t, run):
    event = t["dst"]
    require(number(event["protocol"]) and event["protocol"] == 1)
    require(event["name"] == t["name"] and event["engine"] == t["property"])
    require(event["status"] in ("passed", "sampled") and event["failure"] is None)
    require(event["interrupted"] is False and event["interruption"] is None and event["exhausted"] is False)
    require(number(event["failures"]) and not event["failures"] and event["error"] is None)
    for key in ("inputs", "attempts", "rejected", "duplicates", "probes", "paths", "samples", "steps"):
        require(number(event[key]))
    require(event["inputs"] == run["inputs"] and event["attempts"] + event["probes"] == run["attempts"])
    require(event["attempts"] == event["inputs"] + event["rejected"] + event["duplicates"])
    require(number(run["filtered"]) and run["filtered"] == event["rejected"])
    require(number(run["duplicates"]) and run["duplicates"] == event["duplicates"])
    require(event["samples"] <= event["paths"] and (not event["samples"] or event["status"] == "sampled"))
    if "seeded_samples" in event or "seeded_starts" in event:
        require(t["property"] != "tokio" and number(event["seeded_samples"]) and number(event["seeded_starts"]))
        require(event["seeded_samples"] == event["seeded_starts"] <= event["samples"])
    if t["property"] in ("sim", "tokio"):
        controlled = t["property"] == "sim"
        require(event["schedule_controlled"] is controlled and event["replay_outcome"] is None)
        require(event["replay_mode"] == ("controlled_path" if controlled else "input_only"))
    if t["property"] == "tokio":
        require(event["status"] == "sampled" and not event["paths"] and not event["steps"])
    else:
        require(event["paths"] >= event["inputs"] and event["steps"])

def target(name, t, notes):
    status = t["status"]
    require(text(t["name"]) and positive(t["line"]))
    require(number(t["start"]) and number(t["end"]) and t["start"] < t["end"])
    runs = t["methods"]
    require(type(runs) is list and len({r["name"] for r in runs}) == len(runs))
    require(t["missing"] == [r["name"] for r in runs if r["status"] in ("missing", "timeout")])
    if name != "simulation":
        require("dst" not in t and t["property"] in ("contracts", "panic_freedom"))
    if name == "proof":
        require(status in ("verified", "proof_required", "open_goals", "timeout") and not runs)
        require(t["classes"] == [])
        if status == "proof_required":
            require(text(t["reason"]))
            if t["reason"].startswith("cargo-hax is missing"):
                notes.add("Proof tools unavailable.")
            elif "Proof tools unavailable." not in notes:
                notes.add("Proof unavailable.")
    else:
        require(status in ("tested", "failed", "incomplete", "timeout", "unsupported"))
        for run in runs:
            require(run["status"] in ("passed", "missing", "timeout", "skipped", "failed", "not_applicable"))
            require(number(run["inputs"]))
        if name == "simulation":
            require(t["property"] in ("model", "threads", "sim", "tokio"))
            require(len(runs) == 1 and runs[0]["name"] == ("pbt" if t["property"] == "tokio" else "dst"))
        else:
            classes = t["classes"]
            require(type(classes) is list and set(classes) <= {"loop", "other", "unsafe", "async"})
            expected = {"pbt"} if classes else set()
            if "unsafe" in classes:
                expected.add("miri")
            if "async" in classes:
                expected.update(("schedules", "cancellation"))
            require({r["name"] for r in runs} == expected)
            for run in runs:
                if run["name"] == "miri" and run["status"] == "missing":
                    reason = run["reason"]
                    notes.add("Miri unavailable." if text(reason) and reason.startswith("Miri is not installed")
                              else "Miri incomplete.")
        if status == "unsupported":
            require(not runs and text(t["reason"]))
            notes.add("Unsupported targets.")
        if status == "tested":
            require(runs and runs[0]["status"] == "passed")
            require(positive(runs[0]["attempts"]) and runs[0]["inputs"] <= runs[0]["attempts"])
            require(all((r["status"] == "not_applicable" and r["name"] in ("schedules", "cancellation")) or
                        (r["status"] == "passed" and r["inputs"] and r["reason"] is None) for r in runs))
            if name == "simulation":
                simulation(t, runs[0])
            else:
                pbt = runs[0]
                require(pbt["name"] == "pbt" and all(number(pbt[k]) for k in ("filtered", "duplicates")))
                require(pbt["attempts"] == pbt["inputs"] + pbt["filtered"] + pbt["duplicates"])
    if status in ("verified", "tested"):
        require(t["reason"] is None and not t["missing"])
    if status == "failed":
        failure = t["failure"]
        require(text(failure["kind"]) and any(r["name"] == failure["method"] and r["status"] == "failed" for r in runs))
    elif status not in ("incomplete", "timeout"):
        require(t["failure"] is None)
    return status

def source(name, row, totals, codes, notes):
    error = row["error"]
    kind = None
    if error is not None:
        kind = error["kind"]
        require(text(error["message"]))
        diagnostic = {"input": 2, "syntax": 2, "timeout": 124, "open_goals": 1,
                      "launch": 3, "tool": 3, "evidence": 3, "io": 3, "verification": 3}[kind]
        if kind == "launch" and name == "proof" and "targets" in row:
            notes.add("Proof tools unavailable.")
            codes.append(8)
        else:
            codes.append(diagnostic)
        if "targets" not in row:
            require(set(row) == {"error"})
            totals["incomplete"] += 1
            notes.add("Workspace or patch error.")
            return 0
    require(row["version"] == "@VERSION@" and text(row["path"]) and number(row["elapsed_ms"]))
    require(row["scope"] in ("file", "partial", "function") and row["edition"] in ("2018", "2021", "2024"))
    require(type(row["targets"]) is list)
    results = Counter(target(name, t, notes) for t in row["targets"])
    if not results:
        require(error is not None)
        totals["incomplete"] += 1
    # A file of unsupported targets has input_error in the nested report,
    # but counts only as skipped in check. A missing proof tool also skips.
    if error is not None and kind != "open_goals":
        expected = diagnostic
    elif results["timeout"]:
        expected = 124
    elif not results or set(results) == {"unsupported"}:
        expected = 2
    elif results["failed"]:
        expected = 7
    elif results["open_goals"]:
        expected = 1
    elif results["incomplete"] or results["unsupported"] or results["proof_required"]:
        expected = 8
    else:
        expected = 6 if results["tested"] else 0
    require(exit_code(row) == expected and row["status"] == statuses[expected])
    require(row["verified"] is (expected == 0))
    require(row["file_verified"] is False or (row["file_verified"] is True and expected == 0 and row["scope"] == "file"))
    require(bool(results["open_goals"]) == (kind == "open_goals"))
    require(kind == "open_goals" or "open_obligations" not in row)
    if results["timeout"]:
        codes.append(124)
    totals["passed"] += results["tested"] + results["verified"]
    totals["failed"] += results["failed"]
    totals["incomplete"] += results["timeout"] + results["open_goals"] + results["incomplete"]
    totals["skipped"] += results["unsupported"]
    totals["skipped" if kind in (None, "launch") else "incomplete"] += results["proof_required"]
    return row["elapsed_ms"]

def campaign(name, row, elapsed, totals, codes, notes, units):
    code = exit_code(row)
    require("incremental" not in row)
    if name == "fault":
        require(code != 0)
        message, s = fault(row, code)
        require(row["timing"]["elapsed_ms"] <= elapsed)
        totals.update(passed=s["passed"], failed=s["failed"], incomplete=s["incomplete"],
                      skipped=s["held"] + s["remaining"] + s["unobserved"])
        if row["timed_out"]:
            codes.append(124)
        if s["held"] or s["remaining"] or s["unobserved"]:
            notes.add(f'Held: {s["held"]}. Pending: {s["remaining"]}. Unobserved: {s["unobserved"]}.')
        if s["not_reached"]:
            notes.add(f'Not reached: {s["not_reached"]}.')
        if row["observations"]:
            require("original" in units and all(obs["id"] + " observe" in units for obs in row["observations"]))
        for attempt, duration in zip(row["attempts"], row["timing"]["attempt_ms"]):
            key = f'{attempt["id"]} {attempt["nth"]} {attempt["action"]}'
            require((units[key] == "reused") == (duration is None))
    else:
        message, s = mutation(row, code)
        totals.update(passed=s["caught"], failed=s["missed"],
                      incomplete=s["unviable"] + s["error"] + s["unstable"] + s["timeout"],
                      skipped=s["not_run"] + s["skipped"] + s["outside_selection"])
        if totals["skipped"]:
            notes.add(f'Unsupported: {s["skipped"]}. Outside limit: {s["outside_selection"]}. Not run: {s["not_run"]}.')
        if s["attempted"]:
            require(set(units) == {m["id"] for m in row["mutants"]})
    if code in (2, 3):
        totals["incomplete"] = max(1, totals["incomplete"])
    if code in errors or code == 8:
        notes.add(message)
    codes.append(code)

def method_result(name, method, baseline, units):
    code = exit_code(method)
    elapsed = method["elapsed_ms"]
    evidence = method["evidence"]
    reasons = method["reasons"]
    require(number(elapsed) and type(evidence) is list)
    require(type(reasons) is list and all(text(reason) for reason in reasons))
    require(all(number(method[k]) for k in fields))
    totals, codes, notes = Counter(), [], set()
    if baseline:
        require(not evidence and not elapsed and not units and reasons == ["cargo test did not pass"])
        codes.append(8)
        notes.add("Cargo tests did not pass.")
    elif not evidence:
        if code == 3 and name in ("fault", "mutation"):
            require(reasons == ["campaign could not produce a report"])
            totals["incomplete"] = 1
            notes.add("Campaign report unavailable.")
        else:
            require(not elapsed and not units)
            if code == 124:
                require(reasons == ["no time left in the shared budget"])
            elif code == 2:
                require(name in ("fault", "mutation") and reasons == ["patch does not match current source"])
                notes.add("Patch mismatch.")
            else:
                require(code == 8 and name not in ("fault", "mutation") and reasons == ["no eligible targets in scope"])
                notes.add("No eligible targets.")
        codes.append(code)
    elif name in ("fault", "mutation"):
        require(len(evidence) == 1)
        campaign(name, evidence[0], elapsed, totals, codes, notes, units)
        # The fault CLI records the absence of sites as an incomplete
        # campaign. A check with no eligible targets can count zero sites.
        if name == "fault" and reasons == ["no eligible targets in scope"]:
            require(code == 8 and not evidence[0]["sites"] and evidence[0]["notes"] == ["no eligible fault sites"])
            totals["incomplete"] = 0
    else:
        require(sum(source(name, row, totals, codes, notes) for row in evidence) == elapsed)
    if totals["failed"]:
        codes.append(7)
    if totals["skipped"] or totals["incomplete"]:
        codes.append(8)
    if name not in ("proof", "mutation"):
        codes.append(6)
    require(code == min(codes + [0], key=order.index))
    require(method["timed_out"] is (124 in codes))
    require(all(totals[k] == method[k] for k in fields))
    require(reasons or (code != 8 and not (totals["incomplete"] + totals["skipped"])))
    require(not reasons or code not in (0, 6))
    status = statuses[code]
    if code == 8 and totals["skipped"] == sum(totals.values()):
        status = "skipped"
    if code == 0 and name == "mutation":
        status = "caught"
    require(method["status"] == status)
    if method["timed_out"]:
        notes.add("Timed out.")
    row = [name.capitalize(), status.replace("_", " "), *(str(totals[k]) for k in fields),
           str(elapsed), " ".join(sorted(notes)) or "-"]
    return " | ".join(row)

def summarize(data, code, restored):
    require(data["schema"] == "verificable.check.v1" and data["command"] == "check")
    require(data["version"] == "@VERSION@" and data["scope"] == "diff")
    require(data["verified"] is False and data["file_verified"] is False and data.get("error") is None)
    require(number(data["limit"]) and data["limit"] == sample_limit)
    require(number(data["timeout_seconds"]) and data["timeout_seconds"] == 900)
    require(data["cases"] is None and data["seed"] is None and number(data["elapsed_ms"]))
    require(code == exit_code(data) and data["status"] == statuses[code])
    baseline, cargo = cargo_result(data["cargo"])
    results = data["methods"]
    require(type(results) is dict and results.keys() == methods.keys())
    info = data["incremental"]
    reused = incremental(data, methods.values(), restored, False)
    require(info["truncated"] is False and number(info["stored"]))
    require(number(info["replayed_now"]) and number(info["reused_theorems"]))
    require(info["replayed_now"] + info["reused_theorems"] >= results["proof"]["passed"])
    proofs = [u["status"] for u in info["units"] if u["method"] == "lean"]
    require(not info["reused_theorems"] or "reused" in proofs)
    require(not info["replayed_now"] or any(status != "reused" for status in proofs))
    lines = [cargo, "", "Method | Result | Passed | Failed | Incomplete | Skipped | Time (ms) | Details",
             "--- | --- | ---: | ---: | ---: | ---: | ---: | ---"]
    for name, key in methods.items():
        entries = [u for u in info["units"] if u["method"] == key]
        units = {u["name"]: u["status"] for u in entries}
        if name in ("fault", "mutation"):
            require(len(units) == len(entries))
        lines.append(method_result(name, results[name], baseline, units))
    require(data["cargo"]["elapsed_ms"] + sum(m["elapsed_ms"] for m in results.values()) <= data["elapsed_ms"])
    timed_out = data["elapsed_ms"] >= 900000 or baseline == 124 or any(m["timed_out"] for m in results.values())
    require(data["timed_out"] is timed_out)
    codes = [baseline, *(m["exit_code"] for m in results.values())]
    require(code == min(codes + ([124] if timed_out else []), key=order.index))
    verdict = {7: "Failure observed.", 1: "Open proof goals.", 8: "Incomplete check.", 6: "Tested."}
    heading = errors[code] if code in errors else verdict[code]
    if code == 7 and timed_out:
        heading += " Timed out."
    lines.extend(["", f'Checks reused: {reused} | Elapsed: {data["elapsed_ms"]} ms'])
    return "**" + heading + "**\n\n" + "\n".join(lines), code == 6
"##;
