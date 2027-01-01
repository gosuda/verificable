pub(super) const REPORT: &str = r#"def suggestion(row):
    proposal = row["suggestion"]
    kind = proposal["status"]
    require(kind in suggestions and text(proposal["reason"]))
    if row["status"] != "missed":
        require(kind == ("unavailable" if row["status"] == "caught" else "incomplete"))
    if kind == "confirmed":
        require(positive(proposal["original_inputs"]))
        require(all(number(proposal[k]) and proposal[k] == 2 for k in ("original_passes", "mutant_failures")))
        require(number(proposal["seed"]) and proposal["seed"] == 0)
        require(all(text(proposal[k]) for k in ("test", "code", "property", "command", "limitations")))
        inputs = proposal["input"]
        require(type(inputs) is dict and inputs and all(text(k) and text(v) for k, v in inputs.items()))
        basis = proposal["basis"]
        require(basis["file"] == row["file"] and positive(basis["line"]) and positive(basis["column"]))
        require(basis["kind"] in ("assertion", "hax_lib::ensures") and text(basis["expression"]))
    return kind

def mutation(data, code):
    combined = check == "check"
    require(data["schema"] == "verificable.mutate.v1" and data["command"] == "mutate")
    require(data["version"] == "@VERSION@")
    require(data["verified"] is False and data["file_verified"] is False and data["comparison"] is None)
    require(data["error"] is None or (code in errors and text(data["error"])))
    cargo = data["scope"]
    require(cargo["package"] is None and cargo["workspace"] is combined)
    require(cargo["lib"] is False and cargo["test"] is None)
    selection = data["selection"]
    require(selection["diff"] is True and number(selection["limit"]) and selection["limit"] == sample_limit)
    require(selection["file"] is None and selection["id"] is None)
    s = counts(data, code, scope + ("skipped", "outside_selection") + outcomes)
    rows = data["mutants"]
    require(type(rows) is list and len(rows) == s["selected"])
    require(s["attempted"] == len(rows) - s["not_run"])
    require(type(data["skipped"]) is list and len(data["skipped"]) == s["skipped"])
    require(len(rows) + s["skipped"] + s["outside_selection"] == s["discovered"] <= 65536)
    require(not s["outside_selection"] or len(rows) == sample_limit)
    unavailable = data["backend"] is None
    if unavailable:
        require(code in errors and text(data["error"]) and not s["discovered"])
    else:
        require(data["backend"] == "cargo-mutants 27.1.0")
    for skipped in data["skipped"]:
        require(text(skipped["file"]) and text(skipped["reason"]))
        require(positive(skipped["line"]) and positive(skipped["column"]))
    statuses = Counter(row["status"] for row in rows)
    require(all(statuses[k] == s[k] for k in outcomes) and set(statuses) <= set(outcomes))
    viable = s["caught"] + s["missed"]
    score = data["summary"]["score"]
    require(type(score) is not bool and score == (s["caught"] / viable if viable else None))
    baseline = data["baseline"]
    # The shared deadline can stop discovery, the baseline or any edit.
    stopped = combined and code == 124 and text(data["error"])
    if baseline is None:
        require(not rows or (stopped and not s["attempted"]))
    else:
        require(rows and number(baseline["tests"]) and text(baseline["reason"]))
        failures(baseline["failed_tests"], baseline["tests"], baseline["status"] == "failed")
        if s["attempted"] or stopped:
            require((stopped or not s["not_run"]) and baseline["status"] == "passed" and baseline["tests"])
        else:
            require(bool(baseline["tests"]) == (baseline["status"] == "failed"))
    trials = ([baseline] if baseline else []) + rows
    hints = [cause(trial, trial["status"] == "error") for trial in trials if "cause" in trial]
    hint = cause(data, code == 3 or (code == 124 and s["error"]))
    if hints:
        require(hint == min(hints, key=lambda h: 0 if h == causes["disk_full"] else 2 if h == causes["unknown"] else 1))
    else:
        require(not hint or not rows)
    ids = set()
    suggested = Counter()
    for i, row in enumerate(rows):
        identify(row, ids)
        require((row["status"] == "not_run") == (i >= s["attempted"]))
        require(positive(row["column"]) and text(row["package"]) and text(row["genre"]) and text(row["name"]))
        require(not any(k in row for k in ("pbt", "lean", "before")))
        require(number(row["tests"]) and text(row["reason"]))
        failures(row["failed_tests"], row["tests"], row["status"] == "caught")
        if row["status"] in ("caught", "missed"):
            require(row["tests"] == baseline["tests"])
        else:
            require(not row["tests"])
        if combined:
            require("suggestion" not in row)
        else:
            kind = suggestion(row)
            if row["status"] == "missed":
                suggested[kind] += 1
    if code == 0:
        require(data["status"] == "caught" and 0 < s["caught"] == len(rows))
        return "All selected mutations were caught.", s
    if code == 7:
        require(data["status"] == "missed" and s["missed"] and not (s["error"] or s["timeout"]))
        if not combined:
            s.update(("suggestions_" + k, suggested[k]) for k in suggestions)
        return "Surviving mutation observed." + (" Partial sample." if viable < len(rows) else ""), s
    if code == 8:
        require(not (s["missed"] or s["error"] or s["timeout"]))
        if not rows:
            require(data["status"] == "empty")
            return "Zero mutations selected. No result.", s
        if not s["attempted"]:
            require(baseline["status"] in ("unstable", "failed", "empty", "unviable"))
            require(data["status"] == ("unstable_baseline" if baseline["status"] == "unstable" else "baseline_failed"))
            return "No mutations attempted. Incomplete.", s
        require(data["status"] == "incomplete" and s["caught"] < len(rows))
        return "Incomplete mutation sample.", s
    require(data["status"] == {2: "input_error", 3: "tool_error", 124: "timeout"}[code])
    if not rows:
        require(text(data["error"]))
        if unavailable and code == 3 and not hint:
            return "Tool error. cargo-mutants unavailable.", s
    elif stopped:
        require(s["not_run"])
    elif s["attempted"]:
        require(code == (124 if s["timeout"] else 3 if s["error"] else None))
    else:
        require(baseline["status"] == {3: "error", 124: "timeout"}[code])
    return errors[code] + hint, s
"#;
