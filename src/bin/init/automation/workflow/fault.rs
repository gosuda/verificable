pub(super) const REPORT: &str = r#"def fault_selection(data, s, code):
    sites = data["sites"]
    held = s["held"]
    require(type(sites) is list and number(held) and len(sites) == s["discovered"] + held <= 4096)
    ids = set()
    eligible = []
    for site in sites:
        identify(site, ids)
        require(number(site["end_line"]) and site["end_line"] >= site["line"])
        require(type(site["write"]) is bool)
        if site["reason"] is None:
            require(site["write"] == (site["function"].rsplit("::", 1)[-1] == "write"))
            eligible.append(site)
        else:
            require(text(site["reason"]) and not site["write"])
    require(len(eligible) == s["discovered"])
    selected = [] if code == 0 else eligible[:sample_limit]
    require(len(selected) == s["selected"])
    return eligible, selected

def fault_plans(site, observation, pending):
    # --run has no action or call filter here. Natural errors can
    # leave gaps in the call numbers. Only long writes add a prefix.
    natural_errors = observation["calls"] - observation["successful"]
    previous = 0
    for i in range(1, observation["successful"] + 1):
        if not pending:
            return False
        nth = pending[0]["nth"]
        require(previous < nth <= i + natural_errors)
        previous = nth
        for action in ("fail", "lose-response", "partial-write"):
            if action == "partial-write":
                if not pending or pending[0]["action"] != action:
                    break
                require(site["write"])
            if not pending:
                return False
            row = pending.popleft()
            require(row["id"] == site["id"] and row["nth"] == nth and row["action"] == action)
    return True

def fault_target(row):
    require(positive(row["nth"]))
    if row["action"] == "partial-write":
        require(positive(row["prefix_bytes"]))
    else:
        require("prefix_bytes" not in row)
    return row["id"], row["nth"], row["action"], row.get("prefix_bytes")

def fault_attempts(data, s, terminal):
    attempts = data["attempts"]
    require(type(attempts) is list and len(attempts) == s["attempted"])
    for row in attempts:
        fault_target(row)
        status = row["status"]
        if status == "interrupted":
            require(terminal and row is attempts[-1])
        else:
            require(status in ("passed", "failed", "unviable", "unstable", "inventory_changed", "unconfirmed"))
        failures(row.get("failed_tests", []), min(32, data["original_tests"]), status == "failed")
    results = Counter(row["status"] for row in attempts)
    require(all(results[k] == s[k] for k in ("passed", "failed")))
    require(s["passed"] + s["failed"] == s["injected"])
    return attempts

def fault_inventory(data, s, eligible, observations, attempts, interrupted):
    # A fresh sample has no restored --resume attempts. A timed-out
    # injection is both the last attempt and the first plan still pending.
    summary = data["summary"]
    remaining = data["remaining"]
    require(type(remaining) is list and len(remaining) <= 3 * @MAX_CALLS@)
    for row in remaining:
        require(row["id"] == observations[-1]["id"] and "status" not in row and "failed_tests" not in row)
        fault_target(row)
    if interrupted:
        require(remaining and fault_target(remaining[0]) == fault_target(attempts[-1]))
    unobserved = [] if data["exit_code"] == 0 else [site["id"] for site in eligible[len(observations):]]
    require(data["unobserved"] == unobserved)
    skipped = Counter(site["reason"] for site in data["sites"] if site["reason"] is not None)
    require(summary["skipped_by_reason"] == dict(skipped))
    require(all(positive(n) for n in summary["skipped_by_reason"].values()))
    tested = {row["id"] for row in attempts if row["status"] in ("passed", "failed")}
    for key, value in (("found", len(data["sites"])), ("eligible", len(eligible)),
                       ("reached", sum(obs["calls"] > 0 for obs in observations)), ("tested", len(tested)),
                       ("remaining", len(remaining)), ("unobserved", len(unobserved))):
        require(number(summary[key]) and summary[key] == value)
        s[key] = value
    # Only standalone reports can predate the combined check's plan counts.
    if check == "check" or "planned" in summary or "interrupted" in summary:
        require(number(summary["interrupted"]) and summary["interrupted"] == int(interrupted))
        require(number(summary["planned"]) and summary["planned"] == len(attempts) - int(interrupted) + len(remaining))
        s.update(planned=summary["planned"], interrupted=summary["interrupted"])
    require(all(re.fullmatch("[0-9a-f]{64}", obs["calls_sha256"]) for obs in observations))
    timing = data["timing"]
    times = timing["attempt_ms"]
    require(type(times) is list and len(times) == len(attempts))
    require(all(number(ms) or (ms is None and row["status"] == "passed") for ms, row in zip(times, attempts)))
    if "incremental" in data:
        require(times.count(None) <= data["incremental"]["reused"])
    require(number(timing["elapsed_ms"]) and sum(ms or 0 for ms in times) <= timing["elapsed_ms"])
    resume = data["resume"]
    if resume is not None:
        require(number(resume["schema"]) and resume["schema"] == 1)
        require(number(resume["restored_attempts"]) and not resume["restored_attempts"])
        for field in ("workspace_sha256", "scope_sha256", "inventory_sha256"):
            if field != "inventory_sha256" or observations or resume[field] is not None:
                require(re.fullmatch("[0-9a-f]{64}", resume[field]))
        require(type(resume["checkpointed"]) is bool)
        if resume["checkpointed"]:
            require(data["exit_code"] in (3, 7, 8, 124) and observations and (remaining or unobserved))
    return remaining[int(interrupted):]

def fault(data, code):
    # A fault report has no command envelope. Its resume record has its own schema.
    require(not any(k in data for k in ("schema", "command", "version")))
    require(data.get("error") is None and data.get("verified", False) is False and data.get("file_verified", False) is False)
    s = counts(data, code, scope + ("held", "injected", "passed", "failed", "not_reached", "incomplete"))
    eligible, selected = fault_selection(data, s, code)
    tests = data["original_tests"]
    observations = data["observations"]
    require(type(observations) is list and len(observations) <= len(selected))
    require(code != 2 or not observations)
    require(number(tests) and (not observations or tests > 0) and (selected or tests == 0))
    extended = (check == "check" or "found" in data["summary"]
                or any(k in data for k in ("timed_out", "remaining", "unobserved", "timing", "resume")))
    timeout = data["timed_out"] if extended else code == 124
    require(type(timeout) is bool and (code == 7 or timeout == (code == 124)))
    terminal = code in errors or timeout
    hint = cause(data, code == 3)
    attempts = fault_attempts(data, s, code == 3 or timeout)
    interrupted = bool(attempts and attempts[-1]["status"] == "interrupted")
    pending = deque(attempts)
    if extended:
        pending.extend(fault_inventory(data, s, eligible, observations, attempts, interrupted))
    complete = True
    incomplete = len(attempts) - s["injected"]
    for site, obs in zip(selected, observations):
        require(complete and (pending or len(attempts) < sample_limit))
        require(obs["id"] == site["id"])
        calls, successful = obs["calls"], obs["successful"]
        require(number(calls) and number(successful) and successful <= calls <= @MAX_CALLS@)
        if obs["status"] == "observed":
            require(successful)
            complete = fault_plans(site, obs, pending)
        else:
            require(obs["status"] in ("unviable", "unstable", "baseline_changed", "not_reached", "operation_error"))
            require(not successful and bool(calls) == (obs["status"] == "operation_error"))
            incomplete += 1
    require(not pending and (complete or not extended))
    require(sum(obs["status"] == "not_reached" for obs in observations) == s["not_reached"])
    # A timeout between attempts adds one incomplete result. If it
    # interrupted an attempt, that row already accounts for it.
    notes = data.get("notes", [])
    require(type(notes) is list and all(text(note) for note in notes))
    require(len(notes) >= int(terminal))
    incomplete += int(extended and timeout and not interrupted)
    require(s["incomplete"] == incomplete + len(notes) - int(terminal))
    if code == 0:
        require(data["status"] == "preview" and not s["incomplete"])
        return "Preview only. No fault check ran.", s
    if not terminal:
        limited = int(s["discovered"] > sample_limit)
        if not observations:
            require(len(notes) == limited + 1)
        elif not complete or s.get("remaining") or len(observations) < len(selected):
            require(len(attempts) == sample_limit and len(notes) == limited + 1)
        else:
            # Buffer lengths aren't reported. The last write may
            # still have needed a partial-write beyond the limit.
            last_write = (not extended and len(attempts) == sample_limit and selected[-1]["write"]
                          and attempts[-1]["action"] == "lose-response")
            require(limited <= len(notes) <= limited + int(last_write))
    if code == 6:
        require(data["status"] == "tested" and not s["failed"] and not s["incomplete"])
        require(0 < s["selected"] <= s["injected"] == s["attempted"])
        return "All selected fault checks passed.", s
    if code == 7:
        require(data["status"] == "failed" and s["failed"])
        if timeout:
            return "Fault failure observed. Timed out. Partial sample.", s
        return "Fault failure observed." + (" Partial sample." if s["incomplete"] else ""), s
    if code == 8:
        require(data["status"] == "incomplete" and not s["failed"])
        require(s["incomplete"] or not s["selected"])
        if not s["selected"]:
            return "Zero fault points selected. No result.", s
        if not s["attempted"]:
            return "No fault checks attempted. Incomplete.", s
        return "Incomplete fault sample.", s
    require(data["status"] == {2: "input_error", 3: "error", 124: "timeout"}[code])
    require(not (code == 124 and extended and s["failed"]))
    return errors[code] + hint, s
"#;
