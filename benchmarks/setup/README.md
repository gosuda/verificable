# Measure the cost of the first and next packet proof

Run the **Platforms** workflow manually on a trusted revision with
`measure_setup` selected and `registry` off. Two fresh runners per host
each install the tools once and verify the same two packet contracts twice.
Ordinary PR, push and published-package jobs do not run this experiment.

To run one trial locally, use a disposable host with rustup, a C compiler,
Git, curl, tar, shasum, zstd and Python 3.11 or later. Start from a clean
checkout. Choose a new absolute directory in a private location with room
for a Rust toolchain, Lean and the dependency graph. The script retains
its files for inspection. It needs network access and builds the checkout.

```sh
python3 -IB benchmarks/setup/measure.py "$HOME/packet-trial-1" 1
```

Repeat with a different directory and trial number 2. Collect the JSON
objects after `SETUP_TRIAL` in each of the six logs, one per line. Run
`python3 -IB benchmarks/setup/summarize.py trials.jsonl` to check the
pairs and recompute the table. Use the same source revision, tool commits,
input and lockfiles on every host. Keep installation errors and missing
runs visible. A partial group cannot supply a comparison.

## What each row includes

- `rust` installs minimal stable and nightly Rust with the nightly compiler
  libraries, sources and LLVM tools. The runner already supplies rustup.
- `proof_tools` installs and checks hax, Charon, Aeneas, elan and Lean.
- `cli` builds and installs the checked-out CLI with the official Cargo
  and locked dependencies.
- `good` starts without a Verificable dependency cache. `warm` uses the
  same dependency graph and a new private subject. Both runs disable
  result reuse and check the extraction, audits and three kernel replays
  with `ci/cache.py`. The script also compares the shared object records.
- `miri` measures the additional component after both proofs. These runs
  exercise the packet proofs only. Keep Miri for the full test suite.

Time uses a monotonic clock. Received bytes count non-loopback interfaces
on the whole runner, including protocol traffic and unrelated activity.
Virtual interfaces can count traffic twice. Disk values are allocated
bytes in the trial directory before and after each stage, including
retained builds and proof workspaces. They exclude temporary files
elsewhere and do not measure peak space. The clock excludes counter and
disk scans. The two observations per host describe these runs only.

After the six stages, `ci/closure.py` uses the retained warm subject to
compare the existing Mathlib lookup, a smaller set of roots with the same
closure, and digest checks with and without the downloaded archives. Each
`SETUP_CLOSURE` line identifies its host and trial, records discovery and
initial hashing separately and includes three timings for each strategy.
The timed operations exclude compiling the probe and waiting for the lock.
A digest comparison assumes a trusted initial build. The verifier still
runs its normal dependency lookup and checks fresh subject evidence.
