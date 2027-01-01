"""Run the packaged README samples after the ordinary consumer tests."""
import json
import os
import shlex
import subprocess
from contextlib import ExitStack
from pathlib import Path

from results import require


def cargo(*args, expected=0):
    command = ["cargo", *args]
    print("+", shlex.join(command), flush=True)
    run = subprocess.run(command, stdout=subprocess.PIPE, text=True, encoding="utf-8")
    require(run.returncode == expected, f"expected exit {expected}, got {run.returncode}")
    return run.stdout


def check_pbt(result, name, inputs):
    target, = result["targets"]
    require(result["status"] == "tested" and result["exit_code"] == 6
            and result["verified"] is False and result["file_verified"] is False
            and target["name"] == name and target["status"] == "tested"
            and target["property"] == "contracts" and target["missing"] == []
            and target["failure"] is None and result["error"] is None,
            f"expected a tested contract without a proof for {name}")
    pbt, *others = target["methods"]
    require(pbt["name"] == "pbt" and pbt["status"] == "passed"
            and type(pbt["inputs"]) is int and pbt["inputs"] == inputs and pbt["exhaustive"] is True,
            f"{name} must check all {inputs} inputs")
    inapplicable = ["schedules", "cancellation"] if name == "echo" else []
    require([m["name"] for m in others] == inapplicable
            and all(m["status"] == "not_applicable" and m["inputs"] == 0 and m["reason"]
                    and m["orders"] is None and m["dropped_waits"] is None
                    for m in others), f"{name} must not claim controlled schedules")


if __name__ == "__main__":
    # Cargo.lock alone can include Tokio for inactive targets.
    feature = ("--features", "verificable/tokio")
    adapters = {"turmoil", "turmoil-net", "turmoil-fs", "turmoil-io-uring"}
    supported = adapters if os.name == "posix" else {"turmoil", "turmoil-net"}
    for enabled, args in ((False, ()), (True, feature)):
        tree = cargo("tree", "--locked", "--edges", "normal", "--depth", "2", "--prefix", "none", *args)
        crates = {line.partition(" ")[0] for line in tree.splitlines()}
        require("verificable" in crates and ("tokio" in crates) == enabled, "Tokio must be opt-in")
        require(crates & adapters == (supported if enabled else set()),
                "consumer dependencies do not match the Tokio feature on this platform")
    check_pbt(json.loads(cargo("verificable", "test", "--json", "echo.rs", expected=6)), "echo", 2)
    call = "id::<u8>"
    check_pbt(json.loads(cargo("verificable", "test", "--json", "--function", call, "id.rs", expected=6)),
              call, 256)

    # Keep the default consumer and its existing registrations unchanged.
    with ExitStack() as restore:
        for name in ("tokio", "turmoil"):
            sample = Path(f"{name}.rs")
            test = Path("tests") / sample
            require(not test.exists() and not test.is_symlink(), "unexpected existing consumer test")
            sample.rename(test)
            restore.callback(test.rename, sample)
        out = cargo("test", "--locked", *feature, "--test", "tokio", "--test", "turmoil")
        for name in ("live_reply", "sim_reply", "refund"):
            require(f"test {name}::__verificable_dst ... ok" in out, f"missing {name} test")
        print(out, end="")
