# Does tactic order change the result?

This benchmark for issue #24 uses Verificable 0.7.0 at `8ba22e1`. It fixes
the hax inputs, normalization, tactics, settings and budgets, then measures
the choice of order. The product and the older
[comparison](../../ci/compare_tactics.py) are unchanged.

## Findings on this sample

Both orders closed exactly the same goals in all four rounds on macOS arm64.
The first two numeric columns count distinct goals and contracts in each
round. The last three sum **all four rounds**, including failures. Each pair
of numbers gives identity first and adaptive second.

| Set | Goals closed by both | Contracts replayed by both | Attempts | Raw heartbeats | Attempt seconds |
| --- | ---: | ---: | ---: | ---: | ---: |
| Tuning | 71/71 | 5/5 | 420 / 364 | 414,390,876 / 375,440,477 | 15.811 / 14.634 |
| Held out | 19/20 | 2/3 | 180 / 168 | 103,379,714 / 104,647,603 | 3.984 / 4.037 |
| Controls | 1/6 | 0/2 | 76 / 76 | 16,962,518 / 16,962,227 | 0.734 / 0.726 |

Only three tuning goals and two held-out goals changed order. On
`bulk_savings/33`, adaptive used one attempt in place of eleven. On
`savings/9`, both took thirteen. Adaptive spent 9.4% fewer raw heartbeats
on the tuning set and 1.2% more on the held-out set. These directions
held in each round. On held-out cases, attempt time rose in two rounds
and fell in two.

The held-out reduction in attempt count comes from `square_growth/5`.
Goal 7 of that same contract asks Lean to rule out overflow of
`(side + step) * (side + step)`. It stayed open under both orders, so
neither replayed the theorem. Among the two held-out contracts that did replay,
adaptive used **52 attempts versus 48**. On `spare_capacity/5`, its
`nlinarith` attempt failed and `grind` then succeeded in every round.
The sample gives no evidence of a general speedup or extra coverage from
ordering alone.

Upstream without SMT replayed 3/5 tuning contracts and 2/3 held-out
contracts in a single pass. It left `added_cells` and `savings` open.
Both patched orders closed `added_cells/1` and `savings/15` with
`simp_grind` and `savings/9` with `simp_nlinarith`. Upstream lacks
both tactics. These two additional theorem replays cannot be attributed
to the ordering choice.

We also rebuilt the CLI from a clean archive of the pinned commit and
[repeated the experiment](repeat.jsonl.gz). All 388 pairs reproduced the
same 1,284 attempt outcomes and 56 theorem replays. Adaptive spent 9.4%
fewer raw heartbeats on tuning cases and 1.3% more on held-out cases in
the repeat. The table above uses only the first collection.

## Inspect the evidence

Use Python 3.10 or newer and `patch`. The checker rejects changes to pinned
inputs. In a checkout with the benchmark's base commit, prepare the small
set of original files in a temporary directory. The following commands work
offline without Lean, Cargo or third-party Python packages.

```sh
work=$(mktemp -d)
git archive 8ba22e10e3b30c829585f93a29449095299ed982 \
  lean cases/packet.rs demo/grid/grid.rs ci/controls.sh ci/heuristics.patch | tar -x -C "$work"
mkdir "$work/benchmarks"
cp -R benchmarks/order "$work/benchmarks/"
cd "$work"
python3 -B benchmarks/order/check.py
python3 -B benchmarks/order/check.py --trace spare_capacity/5
python3 -B benchmarks/order/check.py --pairs
python3 -B benchmarks/order/check.py --goals
python3 -B benchmarks/order/check.py --raw benchmarks/order/repeat.jsonl.gz
python3 -B -m unittest discover -s benchmarks/order -v
```

[Results](results.txt) and [paired rows](paired.tsv) are projections of
[raw.jsonl.gz](raw.jsonl.gz). The tests regenerate both. The gzip stream holds
one JSON object per line in execution order. It starts with tool and input pins,
three fresh CLI runs with generated proof and audit scripts, then module builds.
Next come theorem trials with complete Lean JSON diagnostics, audit output, kernel
replay logs, exit codes and elapsed nanoseconds. The last two trials are deliberate
violations of the comparison. Each `ORDER` line inside a proof log records either
a goal with its available tactics or one attempted tactic.

`--trace CASE/N` prints the normalized goal followed by every attempt in
execution order. Try `bulk_savings/33` for a saving, `spare_capacity/5`
for a regression, `square_growth/7` for an open goal or `timeout/2` for a
heartbeat exception. The `base` run is the separate upstream comparison.

`--goals` emits one JSON object per observed goal, including open goals. Each
has an ID, the displayed context and target, the feature, the ordered list of
`[name, [raw limit, Lean syntax]]`, every attempt, first success, costs and
kernel status. `closed` means a tactic discharged this goal. Only `replayed`
credits the enclosing theorem. A single open goal prevents that credit for all
its siblings. Timings include failures. The fields `proof_ns`, `audit_ns` and
`replay_ns` repeat the enclosing theorem's times. Count each once per trial.
Skipped audit and replay times are null.

## What varies

[arms.py](arms.py) instruments temporary copies of the pinned
[ladder](../../lean/Vermilion/Obligations.lean). Both builds compute
`preferNlinarith` and the proposed permutation. One Boolean chooses between
that permutation and the identity. The generator checks byte equality after
substituting that one Boolean. The adaptive order moves only `nlinarith` to
the front on a positive hint. Both orders retain all 14 tactics, including
`simp_grind`, `simp_nlinarith` and the same arithmetic preparation.

The separate upstream comparison reverses [heuristics.patch](../../ci/heuristics.patch)
with zero fuzz and checks the resulting source digest. This recovers Vermilion
`7c83bbca96940538eb282a67ca923893e5aa0e06` with the existing SMT exclusion
([NOTICE](../../NOTICE)). It has 12 tactics and different preparation. Its
results cannot isolate ordering.

The tuning set concatenates [packet](../../cases/packet.rs),
[grid](../../demo/grid/grid.rs) and the two price examples in
[controls.sh](../../ci/controls.sh). The three [held-out contracts](held_out.rs)
exercise linear subtraction, a difference of squares and a branch on a product.
These were fixed before measuring the orders. The heuristic is unchanged.
The [false contract](false.rs) keeps the increment body. At `x = 0` it returns
1 while promising 0. [Rust checks](witness.rs) confirm this witness, test
capacity boundaries and enumerate all 16,384 allowed square inputs. Open proof
search on its own does not establish a counterexample.

There are four rounds per case. The first arm alternates by case and reverses
on the next round. Upstream runs once per case after the pairs. Repetitions
measure the same small sample. The paired rows use adaptive minus identity.
A negative cost delta means the adaptive order spent less.

## Measurement and checks

Each group starts with one `--fresh --no-cache --json --timeout 600 --keep`
invocation. The runner requires unchanged Rust input and saves the original
hax and Lean evidence. The original CLI replayed all five tuning contracts.
It reported `open_goals` and replayed no theorems in either of the two
files containing an open goal. No run reused a subject proof.

Each trial shares the group's extraction and source equalities. Running
one theorem at a time lets the checker replay `headroom` and `spare_capacity`
even though `square_growth` in the same file stayed open.
Each theorem trial builds a new proof and audit in an empty private directory.
It takes the original theorem and audit block verbatim and changes the module
imports and budget option. The proof still uses `hax_mvcgen` and `vrml`.
Successful trials run the original axiom, spec, source correspondence and leaf
checks and require three successful `leanchecker -v` calls, for `Correspondence`,
`Review` and `Trial`. These last two correspond to the CLI's `Check` and
`VerificableProof`. Only `propext`, `Classical.choice` and `Quot.sound` appear
in the recorded audits.

[Meter.lean](Meter.lean) times each attempt through ordinary failure rollback
or restoration on a heartbeat exception. An unclosed attempt must leave the
same unassigned goal. The per-attempt limits are 50,000 Lean units, or
1,000,000 for `split_ifs_hyps` and `scalar_saturate`. The declaration option
is 4,000,000. Since a rung rebases Lean's heartbeat counter, the benchmark
also caps the sum per residual goal at 100,000 units, including failed attempts.
Each attempt receives the smaller of its limit and the remaining sum.
One unit is 1,000 raw heartbeats. Lean checks limits cooperatively. The meter
records overshoot and discards late successes. The timeout control repeats
`increment` with one unit per goal and requires real Lean heartbeat exceptions.
Each trial command has a separate 120-second process watchdog.
A process timeout or an unexpected runtime exception invalidates the comparison.

The heartbeat and attempt-time columns cover only the metered attempts.
Normalization, feature selection, logging, audit and replay fall outside
that interval. Proof time includes imports, normalization, instrumentation and Lean
startup. Cold setup starts with empty subject directories and includes
fresh extraction, the original CLI check and the instrumented module builds.
It excludes CLI compilation, Rust tests and dependency provisioning. OS caches
and machine load are uncontrolled. Goals in a theorem share one Lean process.
Even `square_growth/7`, with the same 14 failed attempts in each arm,
spent 1,433,457 fewer raw heartbeats across the adaptive trials. The report
therefore also shows the subset where the order actually changed.

[evidence.py](evidence.py) checks the complete schedule, source locations,
goal counts, normalized contexts and targets, a Lean expression hash, features,
runtime tactic syntax and limits, ordered attempts, closure traces, exact
failure diagnostics and replay logs. Goal IDs use case and ordinal because
Lean can reuse a case label. The displayed goals in this sample agree before
and after `vrml_norm`. The expression hash is an additional consistency check.
Offline checks validate recorded evidence. Rerun Lean to check proofs again.

Two separately compiled negative controls omit `simp_grind` or lower the
generic rung budget to 49,999. Both must replay `increment` and both must
fail the comparison check. [rejected.jsonl.gz](rejected.jsonl.gz) preserves
three completed trials from an interrupted pilot. Overlapping module search
roots prevented `leanchecker` from finding `Correspondence`. The regression
test requires their rejection. All reported pairs use the fresh run with
disjoint module roots.

## Reproduce with prepared dependencies

Use a trusted, private parent directory with no inherited Rust settings and
an existing dependency cache. Set `BENCH_PARENT` to that directory and
`PACKAGES` to the cache's `packages` directory. Have these tools and inputs
ready on a supported Unix host.

- Rust 1.100.1, the locked crates and nightly-2026-11-25 with `rustc-dev`,
  `rust-src`, `llvm-tools` and `miri`.
- cargo-hax 0.5.1 at `c11a456ec29ac39154cd5e98bc5a9dab26496b39` on `PATH`,
  with Charon `nightly-2026.12.03` and Aeneas `build-cfd79c8` already installed.
- Lean 4.36.0 and prebuilt packages from the [manifest](../../lean/lake-manifest.json),
  including hax-lean v0.3.46 and Mathlib v4.36.0.

Run this block as a shell script. It builds the CLI from the pinned revision
and copies only the benchmark into that tree so the runner reads the original
inputs if the product changes later. Set `OUTPUT` to a new absolute path
outside the temporary directory to retain the raw evidence.

```sh
set -eu
work=$(mktemp -d "$BENCH_PARENT/order.XXXXXXXX")
trap 'rm -rf "$work"' EXIT
export PATH="$(rustup run 1.100.1 rustc --print sysroot)/bin:$PATH"
export ELAN_TOOLCHAIN=leanprover/lean4:v4.36.0
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_PROFILE_TEST_DEBUG=0
export CARGO_PROFILE_DEV_STRIP=none CARGO_PROFILE_TEST_STRIP=none
export CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=2
export CARGO_TARGET_DIR="$work/target" CARGO_BUILD_BUILD_DIR="$work/target"
mkdir "$work/base"
git archive 8ba22e10e3b30c829585f93a29449095299ed982 | tar -x -C "$work/base"
cp -R benchmarks/order "$work/base/benchmarks/order"
cargo build --offline --locked --manifest-path "$work/base/Cargo.toml" --bin cargo-verificable
out=${OUTPUT:-"$work/new.jsonl.gz"}
python3 -B "$work/base/benchmarks/order/run.py" --cli "$work/target/debug/cargo-verificable" \
  --packages "$PACKAGES" --scratch "$work" --out "$out"
python3 -B "$work/base/benchmarks/order/check.py" --raw "$out"
```

[dependencies.py](dependencies.py) is a local adapter for the CLI's three
Lake requests. It checks package revisions against the pinned manifest and
requires the requested Mathlib objects to exist. It compiles the required
workspace modules directly with Lean, then runs the real Lean and leanchecker
commands with an explicit search path. This avoids writes to the prepared
packages and skips downloads. Those prebuilt objects and the tools must be
trusted. The runner uses one Lean thread and a private temporary workspace.
