"""Transport canonical CLI receipts. The CLI still checks each key and outcome."""

import hashlib
import json
import os
from pathlib import Path
import re
import stat
import sys
import tempfile

RECORD_LIMIT = 1 << 20
BUNDLE_LIMIT = 16 << 20
COUNT_LIMIT = 512
HEX = r"[0-9a-f]{64}"


def require(ok):
    if not ok:
        raise ValueError("invalid incremental record or scope")


def emit(name, value, destination="GITHUB_OUTPUT"):
    require(not re.search(r"[\r\n]", str(value)))
    with open(os.environ[destination], "a", encoding="utf-8") as out:
        print(f"{name}={value}", file=out)


def trust(env):
    # A PR can never populate, shadow or restore a trusted push key here.
    ref = env["GITHUB_REF"]
    if (env["GITHUB_EVENT_NAME"] == "push" and env["DEFAULT_BRANCH"]
            and ref == "refs/heads/" + env["DEFAULT_BRANCH"]):
        return "push-" + env["DEFAULT_BRANCH"]
    if (env["ADVISORY"] == "true" and env["GITHUB_EVENT_NAME"] == "pull_request"
            and env["PR_REPO"] == env["REPO"] and re.fullmatch("[1-9][0-9]*", env["PR_NUMBER"])
            and ref == "refs/pull/" + env["PR_NUMBER"] + "/merge"
            and re.fullmatch("[0-9a-f]{40}", env["PR_BASE"])):
        return "pr-" + env["PR_NUMBER"] + "-" + env["PR_BASE"]
    return ""


def scope(env):
    require(re.fullmatch(r"[A-Za-z0-9_.-]{1,80}", env["SCOPE"]))
    require(env["PHASE"] in ("restore", "save") and env["ADVISORY"] in ("true", "false"))
    require(re.fullmatch("[1-9][0-9]*", env["REPO"]))
    tier = trust(env)
    fields = [env[k] for k in ("REPO", "GITHUB_JOB", "RUNNER_OS", "RUNNER_ARCH", "SCOPE")]
    identity = hashlib.sha256(json.dumps([*fields, tier]).encode()).hexdigest()
    prefix = "verificable-results-v1-" + identity + "-"
    root = Path(env["RUNNER_TEMP"]).resolve(strict=True) / prefix[:-1]
    live = root / "live"
    if env["PHASE"] == "restore":
        root.mkdir(mode=0o700)
        live.mkdir(mode=0o700)
        emit("VERIFICABLE_INCREMENTAL_DIR", live, "GITHUB_ENV")
    else:
        require(env.get("VERIFICABLE_INCREMENTAL_DIR") == str(live))
        require(root.resolve(strict=True) == root and live.resolve(strict=True) == live)
    if tier and os.name == "posix":
        emit("bundle", root / "successes.jsonl")
        emit("prefix", prefix)
        emit("key", prefix + env["GITHUB_RUN_ID"] + "-" + env["GITHUB_RUN_ATTEMPT"])


def validated(raw):
    require(0 < len(raw) <= RECORD_LIMIT)
    record = json.loads(raw.decode("utf-8"))
    require(type(record) is dict and list(record) == ["schema", "key", "result", "checksum"])
    key = record["key"]
    require(type(record["schema"]) is int and record["schema"] == 1 and re.fullmatch(HEX, key))
    require(type(record["result"]) is dict)
    options = dict(ensure_ascii=False, allow_nan=False, separators=(",", ":"))
    body = json.dumps(record["result"], sort_keys=True, **options).encode()
    digest = hashlib.sha256()
    for part in (b"verificable-result-v1", key.encode(), body):
        digest.update(len(part).to_bytes(8, "little"))
        digest.update(part)
    require(record["checksum"] == digest.hexdigest())
    require(json.dumps(record, **options).encode() == raw)
    return key + ".json"


def read(path, limit):
    fd = os.open(path, os.O_NOFOLLOW | os.O_RDONLY | os.O_NONBLOCK)
    with os.fdopen(fd, "rb") as stream:
        info = os.fstat(fd)
        require(stat.S_ISREG(info.st_mode) and info.st_nlink == 1 and info.st_size <= limit)
        data = stream.read(info.st_size + 1)
        require(len(data) == info.st_size)
        return data


def restore(bundle, live):
    raw = read(bundle, BUNDLE_LIMIT)
    require(raw.endswith(b"\n") and 0 < raw.count(b"\n") <= COUNT_LIMIT)
    with tempfile.TemporaryDirectory(dir=bundle.parent) as tmp:
        stage = Path(tmp) / "live"
        stage.mkdir(mode=0o700)
        for line in raw[:-1].split(b"\n"):
            with (stage / validated(line)).open("xb") as out:
                out.write(line)
        # The original directory is empty. Never merge partial archives.
        stage.replace(live)
    return raw.count(b"\n")


def save(bundle, live):
    with os.scandir(live) as entries:
        candidates = []
        for item in entries:
            require(len(candidates) < 4096 and re.fullmatch(HEX + r"\.json", item.name))
            require(item.is_file(follow_symlinks=False))
            candidates.append((item.stat(follow_symlinks=False).st_mtime_ns, item.name))
    records = {}
    size = 0
    for _, name in sorted(candidates, reverse=True)[:COUNT_LIMIT]:
        data = read(live / name, RECORD_LIMIT)
        require(name == validated(data))
        if size + len(data) + 1 > BUNDLE_LIMIT:
            break
        records[name] = data
        size += len(data) + 1
    if not records:
        return False
    raw = b"".join(records[key] + b"\n" for key in sorted(records))
    try:
        if read(bundle, BUNDLE_LIMIT) == raw:
            return False
    except (OSError, ValueError):
        pass
    with tempfile.TemporaryDirectory(dir=bundle.parent) as tmp:
        stage = Path(tmp) / "new"
        stage.write_bytes(raw)
        stage.replace(bundle)
    return True


def main(command):
    os.umask(0o077)
    if command == "scope":
        scope(os.environ)
        return
    bundle = Path(os.environ["BUNDLE"])
    live = bundle.parent / "live"
    require(bundle.parent.resolve(strict=True) == bundle.parent)
    try:
        require(live.resolve(strict=True) == live)
        if command == "import":
            emit("records", restore(bundle, live))
        else:
            require(command == "save")
            emit("changed", str(save(bundle, live)).lower())
    except (OSError, ValueError, TypeError, RecursionError, OverflowError):
        print("No results transferred. Only the CLI can validate a check.")


if __name__ == "__main__":
    main(sys.argv[1])
