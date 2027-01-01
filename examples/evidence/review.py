"""Inspect v1 records with the Python standard library. Never run a replay."""
import argparse
import json
from pathlib import Path
import re


RUST_COMMANDS = {"proof", "test", "check", "inventory", "mutate", "fault"}


def familiar(data):
    producer = data["producer"]
    return (producer["language"] == "rust" and producer["name"] == "verificable"
            and data["report"]["command"] in RUST_COMMANDS)


class Invalid(ValueError):
    pass


def require(ok, why="Invalid or incomplete evidence"):
    if not ok:
        raise Invalid(why)


def unique(pairs):
    obj = dict(pairs)
    require(len(pairs) == len(obj), "Duplicate JSON key")
    return obj


def tag(value):
    require(isinstance(value, str) and re.fullmatch(r"[a-zA-Z0-9][a-zA-Z0-9_.+-]{0,127}", value))


def digest(value):
    require(isinstance(value, str) and re.fullmatch(r"[a-f0-9]{64}", value))


def number(value):
    require(type(value) is int and 0 <= value < 2**64)


def fields(obj, names, validate, nullable=False):
    require(isinstance(obj, dict))
    for key in names.split():
        if not nullable or obj[key] is not None:
            validate(obj[key])


def mapping(values, validate):
    require(isinstance(values, dict))
    for key, value in values.items():
        tag(key)
        validate(value)


def validate_row(row, command):
    fields(row, "method status", tag)
    require(re.fullmatch(r"(/[A-Za-z0-9_]+)*", row["pointer"]))
    for field in ("reasons", "assumptions", "uncovered"):
        tags = row[field]
        require(isinstance(tags, list) and len(tags) == len(set(tags)))
        for label in tags:
            tag(label)
    subject = row["subject"]
    fields(subject, "file_id target_id source_sha256", digest, True)
    fields(subject, "edition mode", tag, True)
    fields(subject, "line start end", number, True)
    require(subject["line"] != 0)
    tag(subject["boundary"])
    if subject["start"] is not None or subject["end"] is not None:
        require(subject["start"] < subject["end"])
    if "exit_code" in row:
        number(row["exit_code"])
        require(row["exit_code"] <= 255)
    if "target_status" in row:
        tag(row["target_status"])
    if "private" in row:
        require(isinstance(row["private"], dict))
    counts = row["counts"]
    mapping(counts, number)
    mapping(row["denominators"], number)
    mapping(row.get("limits", {}), number)
    mapping(row.get("fingerprints", {}), digest)
    for key, total in row["denominators"].items():
        require(counts[key] <= total)
    if "replay" in row:
        replay = row["replay"]
        for name in ("schedule_controlled", "decisions", "observations", "available"):
            require(type(replay[name]) is bool)
        require(replay["reproduced"] is None or type(replay["reproduced"]) is bool)
        require(replay["outcome"] in (None, "passed", "same_failure", "different_failure"))
        controlled = replay["schedule_controlled"]
        require(replay["mode"] == ("controlled_path" if controlled else "input_only"))
        if not controlled:
            require(not replay["decisions"] and not replay["observations"])
            require(all(counts.get(k, 0) == 0 for k in ("paths", "samples", "steps")))
        if command and subject["mode"] in ("tokio", "turmoil"):
            require(not controlled)
        if command and subject["mode"] in ("sim", "threads", "model"):
            require(controlled)
        if replay["outcome"] == "same_failure":
            require(replay["reproduced"] is True)
        if replay["outcome"] in ("different_failure", "passed"):
            require(not controlled and replay["reproduced"] is not True)
        if command and replay["outcome"] == "passed":
            require(row["target_status"] == "incomplete" and row["status"] == "missing")
    if command and row["status"] == "verified":
        allowed = {"proof": ("proof",), "test": ("proof_summary", "test"),
                   "check": ("proof_summary", "test", "check")}
        require(row["method"] in allowed.get(command, ()))
        if row["method"] == "check":
            require(subject["mode"] == "proof")
        if row["method"] == "proof":
            require(counts["replayed"] == row["denominators"]["replayed"] == 1)
            require(subject["target_id"] and subject["boundary"] in ("source", "model")
                    and subject["edition"] in ("2021", "2024"))
    if command and row["method"] == "proof" and row["status"] == "proved":
        require(command == "inventory" and counts["replayed"] == row["denominators"]["replayed"] == 1)
    if command and subject["mode"] in ("tokio", "turmoil", "sim", "threads", "model"):
        if row["method"] in ("pbt", "dst"):
            require(row["method"] == ("pbt" if subject["mode"] == "tokio" else "dst"))
            require("replay" in row or "scenario_receipt" in row["uncovered"]
                    and row["status"] in ("missing", "timeout", "skipped"))


def validate(data):
    require(data["schema"] == "verificable.evidence.v1", "Unsupported evidence version")
    producer, report, ctx = data["producer"], data["report"], data["context"]
    fields(producer, "language name version", tag)
    fields(report, "command status", tag)
    command = report["command"] if familiar(data) else None
    fields(report, "scope", tag, True)
    fields(report, "sha256", digest)
    fields(report, "settings_sha256", digest, True)
    number(report["exit_code"])
    require(report["exit_code"] <= 255)
    require(report["file_verified"] is None or type(report["file_verified"]) is bool)
    cache = report["incremental"]
    if cache is not None:
        fields(cache, "executed reused bypassed stored replayed_now reused_theorems", number)
        tag(cache["mode"])
        require(type(cache["truncated"]) is bool)
    fields(ctx, "project revision requirement model record", tag, True)
    fields(ctx, "build_sha256", digest, True)
    mapping(ctx["tools"], tag)
    mapping(ctx["limits"], number)
    rows = data["records"]
    require(isinstance(rows, list) and rows)
    number(report["record_count"])
    require(report["record_count"] == len(rows), "Record count mismatch")
    for row in rows:
        validate_row(row, command)
    require(len({r["pointer"] for r in rows}) == len(rows))
    if command in ("proof", "test"):
        verified = report["status"] == "verified"
        require(verified == (report["exit_code"] == 0))
        if report["file_verified"]:
            require(verified and report["scope"] == "file")
        if command == "proof":
            require(report["file_verified"] == (verified and report["scope"] == "file"))
            require(all(r["method"] == "proof" and (r["status"] == "verified") == verified for r in rows))
            if verified:
                require(report["scope"] in ("file", "function"))
                require(all((r["subject"]["boundary"] == "model") == (ctx["model"] is not None)
                            for r in rows))
        elif verified:
            require(any(r["method"] == "proof_summary" and r["status"] == "verified" for r in rows))
            require(all(r["method"] == "coverage" or r["method"] in ("test", "proof_summary")
                        and r["status"] in ("verified", "empty") for r in rows))


def load(path):
    with Path(path).open("rb") as source:
        raw = source.read(64 * 1024 * 1024 + 1)
    require(len(raw) <= 64 * 1024 * 1024, "Evidence exceeds 64 MiB")
    data = json.loads(raw.decode("utf-8"), object_pairs_hook=unique,
                      parse_constant=lambda _: require(False))
    validate(data)
    return data


def join(documents):
    """Check a common source target. Keep the outcomes separate."""
    require(len(documents) >= 2, "A join needs at least two reports")
    identity, settings = None, {}
    for data in documents:
        ctx, report, producer = data["context"], data["report"], data["producer"]
        command = report["command"]
        require(producer["language"] == "rust" and producer["name"] == "verificable"
                and command in ("proof", "test") and report["scope"] in ("function", "file"),
                "Join requires standalone Rust proof or test reports")
        common = [ctx[k] for k in ("project", "revision", "build_sha256", "requirement")]
        require(all(common) and ctx["tools"].get("verificable") and report["settings_sha256"],
                "Missing project, revision, build, requirement or tool settings")
        # Proof selectors and sampling budgets have different units. Compare
        # those within a command, and require the same build across commands.
        options = (report["settings_sha256"], ctx["limits"],
                   [(r["method"], r.get("limits", {})) for r in data["records"]])
        require(settings.setdefault(command, options) == options, "Different command settings")
        for row in data["records"]:
            subject = row["subject"]
            require(subject["boundary"] in ("source", "model") and all(v is not None for v in subject.values()),
                    "Missing or unsupported subject identity")
            require((subject["boundary"] == "model") == (ctx["model"] is not None))
            key = (producer, common, ctx["tools"], ctx["model"], report["scope"],
                   subject, "requires" in row["assumptions"])
            if identity is None:
                identity = key
            require(identity == key, "Different sources, targets, builds or model boundaries")


def review(data):
    report, ctx, producer = data["report"], data["context"], data["producer"]
    label = ctx["record"] or report["sha256"][:12]
    print(f"{label}  {producer['language']}  {report['command']} {report['status']}  exit {report['exit_code']}")
    missing = [k for k in ("project", "revision", "build_sha256", "requirement") if ctx[k] is None]
    if missing:
        print("  REVIEW missing " + ", ".join(missing))
    for row in data["records"]:
        subject, counts = row["subject"], row["counts"]
        gaps = list(row["uncovered"])
        if not familiar(data):
            gaps.append("review_producer_semantics")
        if subject["boundary"] == "model":
            gaps.append("model_only")
        if subject["boundary"] in ("model", "source", "runtime", "simulation") and subject["target_id"]:
            if not subject["file_id"] or not subject["source_sha256"]:
                gaps.append("missing_source_identity")
        if row["status"] not in ("verified", "passed", "caught", "tested", "proved", "measured", "observed"):
            gaps.append(row["status"])
        if row.get("target_status") not in (None, "tested"):
            gaps.append(row["target_status"])
        details = [f"{k}={counts[k]}/{total}" for k, total in row["denominators"].items() if total]
        limits = row.get("limits", {})
        multiple = row["method"] == "pbt" and "max_failures" in limits
        if multiple:
            details.append(f"max_failures={limits['max_failures']}")
            details.extend(f"{k}={n}" for k, n in counts.items()
                           if k == "failures" or n and k.startswith(("example_", "examples_")))
        if "replay" in row:
            replay = row["replay"]
            details.append(replay["mode"])
            if replay["outcome"]:
                details.append(f"retry={replay['outcome']}")
        if subject["mode"]:
            details.append(f"mode={subject['mode']}")
        if subject["target_id"]:
            details.append(f"target={subject['target_id'][:12]}")
        if row["assumptions"]:
            details.append("assumes " + ", ".join(row["assumptions"]))
        if row["reasons"]:
            details.append(", ".join(f"{k}={counts[k]}" if multiple and k in counts else k
                                     for k in row["reasons"]))
        marker = "  REVIEW " + ", ".join(dict.fromkeys(gaps)) if gaps else ""
        result = " ".join([row["method"], row["status"], *details])
        print(f"  {row['pointer'] or '/'}  {result}{marker}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--join", action="store_true", help="require the same fully identified target")
    parser.add_argument("files", nargs="+")
    args = parser.parse_args()
    try:
        documents = [load(path) for path in args.files]
        if args.join:
            join(documents)
    except Invalid as error:
        parser.exit(2, f"{error}\n")
    except (OSError, ValueError, TypeError, KeyError, RecursionError):
        parser.exit(2, "Unreadable, malformed or incomplete evidence\n")
    for doc in documents:
        review(doc)


if __name__ == "__main__":
    main()
