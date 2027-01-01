//! Validate the combined report against the reports it wraps. Each method
//! counts different things. Never add their counts to produce a verdict.
pub(super) const REPORT: &str = r##"order = (7, 124, 3, 2, 1, 8, 6, 0)
statuses = {0: "verified", 1: "open_goals", 2: "input_error", 3: "tool_error",
            6: "tested", 7: "failed", 8: "incomplete", 124: "timeout"}
methods = {"proof": "lean", "property": "pbt", "simulation": "dst", "fault": "fault", "mutation": "mutate"}
fields = ("passed", "failed", "incomplete", "skipped")
outside_project = "changed Rust source outside project discovery"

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
    require(positive(run["attempts"]))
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
        require(t["property"] not in ("tokio", "turmoil") and number(event["seeded_samples"]) and number(event["seeded_starts"]))
        require(event["seeded_samples"] == event["seeded_starts"] <= event["samples"])
    if t["property"] in ("sim", "tokio", "turmoil"):
        controlled = t["property"] == "sim"
        require(event["schedule_controlled"] is controlled and event["replay_outcome"] is None)
        require(event["replay_mode"] == ("controlled_path" if controlled else "input_only"))
    if t["property"] in ("tokio", "turmoil"):
        require(event["status"] == "sampled" and not event["paths"] and not event["steps"])
    else:
        require(event["paths"] >= event["inputs"] and event["steps"])

def passed_property(t, run):
    # The workflow does not override Tester.cases. Miri replays a subset,
    # and registered scenarios (including Tokio PBT) set their own budgets.
    if run["name"] == "miri":
        return
    require(type(run["exhaustive"]) is bool and (run["exhaustive"] or run["inputs"] >= 1000))
    require(number(run["attempts"]) and run["inputs"] <= run["attempts"] <= 65536)
    if run["name"] != "pbt":
        require(not run["exhaustive"])
        if run["name"] == "schedules":
            require(number(run["orders"]) and run["orders"] >= 2)
        return
    require(all(number(run[k]) for k in ("filtered", "duplicates", "guided", "unchecked")))
    require(run["attempts"] == run["inputs"] + run["filtered"] + run["duplicates"])
    require(t["generation"] in (None, "filter", "direct", "partial"))
    require(t["requires"] is (t["generation"] is not None))
    require(not run["unchecked"] and (not run["filtered"] or t["requires"]))
    require(run["guided"] <= run["attempts"])
    if run["guided"]:
        require(not run["exhaustive"] and t["generation"] in ("direct", "partial"))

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
        require(t["classes"] == [] and t.get("outside_proof") is None)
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
            if run["status"] == "passed":
                require(run["inputs"] and run["reason"] is None)
            if run["status"] == "timeout":
                require(status == "timeout")
            if run["status"] == "not_applicable":
                require(run["name"] in ("schedules", "cancellation") and text(run["reason"]))
        if name == "simulation":
            require(t["classes"] == [] and t["property"] in ("model", "threads", "sim", "tokio", "turmoil"))
            require(len(runs) == 1 and runs[0]["name"] == ("pbt" if t["property"] == "tokio" else "dst"))
        else:
            classes = t["classes"]
            require(type(classes) is list and set(classes) <= {"loop", "other", "unsafe", "async"})
            require(len(classes) == len(set(classes)) and ("other" not in classes or len(classes) == 1))
            expected = {"pbt"} if classes else set()
            if "unsafe" in classes:
                expected.add("miri")
            if "async" in classes:
                expected.update(("schedules", "cancellation"))
            require({r["name"] for r in runs} == expected)
            for run in runs:
                if run["status"] == "passed":
                    passed_property(t, run)
                if run["name"] == "miri" and run["status"] == "missing":
                    reason = run["reason"]
                    notes.add("Miri unavailable." if text(reason) and reason.startswith("Miri is not installed")
                              else "Miri incomplete.")
        if status == "unsupported":
            require(not runs and text(t["reason"]))
            notes.add("Unsupported targets.")
        if status == "tested":
            require(runs and runs[0]["status"] == "passed")
            require(all(r["status"] in ("passed", "not_applicable") for r in runs))
            if name == "simulation":
                simulation(t, runs[0])
            else:
                require(runs[0]["name"] == "pbt")
    if status in ("verified", "tested"):
        require(t["reason"] is None and not t["missing"])
    failure = t["failure"]
    if failure is not None:
        require(text(failure["kind"]) and type(failure["reproduced"]) is bool)
        allowed = {"failed": ("failed",), "timeout": ("failed", "timeout"), "incomplete": ("failed", "missing")}
        require(any(r["name"] == failure["method"] and r["status"] in allowed[status] for r in runs))
    else:
        require(status != "failed" and all(r["status"] != "failed" for r in runs))
    return status

def source_files(methods):
    # Discovery assigns one edition per file. A patch path it did not
    # discover must appear exactly once in each source method's skips.
    editions, skipped = {}, {}
    for name in ("proof", "property"):
        method = methods[name]
        paths = skipped[name] = set()
        for row in method["evidence"]:
            if row.get("status") != "skipped":
                if "path" in row:
                    edition = editions.setdefault(row["path"], row["edition"])
                    require(edition == row["edition"])
                continue
            require(set(row) == {"path", "status", "reason", "elapsed_ms"})
            path = row["path"]
            require(text(path) and path.endswith(".rs") and path not in paths)
            parts = path.split("/")
            require("src" in parts[:-1] and not {"", ".", ".."}.intersection(parts))
            require(row["reason"] == outside_project and number(row["elapsed_ms"]) and not row["elapsed_ms"])
            paths.add(path)
        require((outside_project in method["reasons"]) == bool(paths))
    require(skipped["proof"] == skipped["property"] and skipped["proof"].isdisjoint(editions))

def source(name, row, totals, codes, notes):
    if row.get("status") == "skipped":
        require(name in ("proof", "property"))
        totals["skipped"] += 1
        notes.add("Changed files outside project discovery.")
        return 0
    require(not any(k in row for k in ("schema", "command", "incremental")))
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
            if diagnostic == 3:
                notes.add("Tool error.")
        if "targets" not in row:
            require(set(row) == {"error"})
            totals["incomplete"] += 1
            notes.add("Workspace or patch error.")
            return 0
    require(row["version"] == "@VERSION@" and text(row["path"]) and number(row["elapsed_ms"]))
    require(row["scope"] in ("file", "partial", "function") and row["edition"] in ("2018", "2021", "2024"))
    if name != "simulation":
        require(number(row["seed"]) and row["seed"] == 0)
    require(type(row["targets"]) is list)
    results = Counter(target(name, t, notes) for t in row["targets"])
    if row["edition"] == "2018":
        require(not results["verified"] and not results["open_goals"])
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
    # A later timeout or tool error stays in the nested TestReport. Count a
    # reproduced counterexample once in check, preserving the diagnostic.
    confirmed = sum((t["status"] == "timeout" or (t["status"] == "incomplete" and expected == 3))
                    and t["failure"] is not None and t["failure"]["reproduced"] for t in row["targets"])
    totals["passed"] += results["tested"] + results["verified"]
    totals["failed"] += results["failed"] + confirmed
    totals["incomplete"] += results["timeout"] + results["open_goals"] + results["incomplete"] - confirmed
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
        require(reasons or code in (0, 6))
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
    source_files(results)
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
        if name == "property":
            # One incremental unit per runnable target, including bypasses.
            # Names are truncated to 160 characters and can repeat across files.
            passed = Counter(t["name"][:160] for row in results[name]["evidence"]
                             for t in row.get("targets", []) if t["status"] == "tested")
            require(not (passed - Counter(u["name"] for u in entries)))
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
