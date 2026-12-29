"""Run two independent proof suites on one four-core Verify runner."""
from concurrent.futures import ThreadPoolExecutor, as_completed
from contextlib import ExitStack
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import time


def run(command, cache, log):
    env = dict(os.environ, XDG_CACHE_HOME=str(cache), LEAN_NUM_THREADS="2", CARGO_BUILD_JOBS="2")
    start = time.monotonic()
    try:
        status = subprocess.run(command, env=env, stdout=log, stderr=subprocess.STDOUT).returncode
    except OSError as error:
        log.write(str(error).encode() + b"\n")
        status = 127
    return status, time.monotonic() - start


def main(args):
    if args.count("--") != 1 or not 2 <= args.index("--") <= len(args) - 3:
        sys.exit("usage: parallel.py interpreter script [args] -- interpreter script [args]")
    split = args.index("--")
    commands = (args[:split], args[split + 1:])
    primary = Path(os.environ["XDG_CACHE_HOME"])
    secondary = Path(os.environ["RUNNER_TEMP"]) / "parallel-cache"
    if (not primary.is_absolute() or not secondary.is_absolute()
            or not (primary / "verificable").is_dir()
            or not (secondary / "verificable").is_dir()
            or (secondary / "verificable").samefile(primary / "verificable")):
        sys.exit("Expected two independent Lake caches prepared by ci/cache.py")

    # Never interleave solver diagnostics. Report both statuses even when
    # the first command fails. Each complete log gets its own Actions group.
    failed = False
    with ExitStack() as files, ThreadPoolExecutor(max_workers=2) as pool:
        pending = {}
        for command, cache in zip(commands, (primary, secondary)):
            label = command[1]
            print(f"Starting {label}", flush=True)
            log = files.enter_context(tempfile.TemporaryFile())
            pending[pool.submit(run, command, cache, log)] = label, log
        for task in as_completed(pending):
            label, log = pending[task]
            status, elapsed = task.result()
            print(f"::group::{label} ({elapsed:.2f} s, exit {status})", flush=True)
            log.seek(0)
            shutil.copyfileobj(log, sys.stdout.buffer)
            print("\n::endgroup::", flush=True)
            if status:
                print(f"::error file={label}::{label} failed with exit {status}", flush=True)
                failed = True
    return int(failed)


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
