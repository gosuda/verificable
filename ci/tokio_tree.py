"""Verify the public feature boundary on each native CI host."""
import os
import subprocess


def normal(*features):
    tree = subprocess.check_output(
        ["cargo", "tree", "--locked", "--prefix", "none", "--edges", "normal", *features],
        text=True,
    )
    return {line.split()[0] for line in tree.splitlines() if line}


adapters = {"turmoil", "turmoil-net", "turmoil-fs", "turmoil-io-uring"}
in_default = normal() & (adapters | {"tokio"})
if in_default:
    raise SystemExit(f"default build activated {sorted(in_default)}")
expected = adapters if os.name == "posix" else {"turmoil", "turmoil-net"}
enabled = normal("--features", "tokio") & adapters
if enabled != expected:
    raise SystemExit(f"expected {sorted(expected)}, found {sorted(enabled)}")
print("Default tree excludes Tokio and Turmoil. Tokio adapters:", *sorted(enabled))
