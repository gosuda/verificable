# Measure the cost of the first and next packet proof

In [six fresh jobs](https://github.com/gosuda/verificable/actions/runs/53167947502)
at [39ae26f](https://github.com/gosuda/verificable/commit/39ae26fc7c366563362a1e9e2a34a52ff48c0bbd),
each host proved both packet contracts twice. These are measurements of
that development revision, before the additional expression semantics.
Each cell lists trials 1 and 2. Installation includes both Rust toolchains,
the proof tools and building the CLI. Received data includes installation
through the first proof. Disk is cumulative through the second proof.

| Host | Install (s) | First proof (s) | Next proof (s) | Received (MiB) | Disk (GiB) |
| --- | ---: | ---: | ---: | ---: | ---: |
| Linux amd64 | 73.08, 71.54 | 177.58, 172.95 | 25.74, 25.75 | 1413, 1413 | 8.76, 8.76 |
| Linux arm64 | 62.33, 63.24 | 202.18, 212.84 | 32.87, 35.46 | 1370, 1371 | 8.54, 8.54 |
| macOS arm64 | 92.95, 92.67 | 316.67, 315.12 | 85.25, 83.29 | 1413, 1390 | 8.15, 8.15 |

The proof used 1,515 downloaded and four locally built modules in each
job. Restricting the 42 roots to 10 produced the same closure. Each time
below is a median of three operations in one job, except for discovery,
which ran once per job. The indexed column hashes installed files and
the archives once the required file list is known.

| Host | Normal lookup (s) | Fewer roots (s) | Discovery (s) | Indexed (s) |
| --- | ---: | ---: | ---: | ---: |
| Linux amd64 | 1.93, 1.81 | 1.93, 1.82 | 2.65, 2.62 | 0.80, 0.80 |
| Linux arm64 | 2.66, 2.65 | 2.65, 2.61 | 3.77, 3.76 | 1.00, 1.04 |
| macOS arm64 | 6.01, 6.30 | 5.99, 6.07 | 7.60, 7.88 | 1.05, 1.10 |

Discovering the full set cost more than the lookup in every trial.
An existing index could cut lookup time, provided a future checker can
validate its completeness and provenance as the graph changes. The
current verifier keeps the lookup. Installing Miri after both proofs
took 0.33 to 0.43 seconds. Omitting it saves little for these jobs.

Recompute the measurements from [stage records](trials.jsonl) and
[closure samples](closures.jsonl) with
`python3 -IB benchmarks/setup/summarize.py benchmarks/setup/trials.jsonl benchmarks/setup/closures.jsonl`.

## Reproduce the trials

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
