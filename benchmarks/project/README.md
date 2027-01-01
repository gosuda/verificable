# Case sensitivity in fancy-regex 0.20.0

**Four agent-written properties ran against the real matcher. One of
four selected functions had an isolated contract proof.** All four
in-place proof attempts were rejected. The cases found one deliberately
seeded fault and no confirmed upstream defect.

For issue #23, the [sampling plan](plan.json) was signed in
`406203b914163763687d738719729f9923f5551f` after the untouched suite
ran and before any conversion. It set a 90-minute budget for one agent,
four tests, four functions, one mutant and two confirmation runs.
The [observations](results.json) are separate from the bitcoin-rs
estimate. This purposive sample gives no conversion rate for the rest
of either project.

## Source and selection

The [published crate](https://static.crates.io/crates/fancy-regex/fancy-regex-0.20.0.crate)
records revision `031e5e569ab9f142abb466dfd51a5230c398bf9d` in
`.cargo_vcs_info.json`. The archive contains 36 Rust files with 29,474
physical lines, including tests, examples and benchmarks. We use the
packaged manifest and lockfile. The archive, license, lockfile and isolated
function hashes are pinned in the plan.

The package declares [MIT](https://opensource.org/license/mit). Its
`LICENSE` credits The Fancy Regex Authors (2015) and `src/lib.rs` carries
their 2026 notice. Keep the copyright and permission notices with copies
or substantial portions. The runner extracts source locally and keeps
those notices in the temporary crate. This directory contains new test
logic, locations and measurements. It redistributes no upstream source files.

We counted libtest functions from the library and ten integration targets
with the default `unicode`, `perf`, `std` and `variable-lookbehinds` features.
The untouched build ran 704 tests with 704 passes, zero failures and zero
ignored. The `leftmost_longest` target contributed zero with these features.
Doctests, examples, benchmarks and alternate features are outside this
count. A single test that runs an internal data table counts once.

All 45 tests in `tests/regex_options.rs` were eligible. We selected every
name starting with `check_` and containing `casing`. That keeps both settings,
scoped inline flags and a lookbehind on the same builder path. All four
tests remain in place. The runner reads their five pattern and flag pairs
directly from the declared lines and adds [four tests and two link
checks](cases.rs) to temporary library copies.

## What the four tests cover

`cargo verificable generalize --test regex_options --json` suggested
improvements for 41 tests and held four. There were zero automatic conversions.
Each selected test received a suggestion because the call was unsupported
or unresolved. One agent wrote the tests, the contract and the temporary
adapter. There were no hand conversions by a human.

| Step | Tests per run |
| --- | ---: |
| Discovered in the pinned build | 704 |
| Eligible in the options target | 45 |
| Selected and attempted | 4 |
| Converted by the agent | 4 |
| Built and executed | 4 |
| Proved as test functions | 0 |

Each check asks whether the real matcher accepted the input. Errors fail
the property, including when the expected result is false. The original
assertions are rerun separately. Line numbers below refer to
`tests/regex_options.rs`.

| Test and lines | Inputs | Expected matches | Original matches | Wrong answers with seeded fault |
| --- | ---: | ---: | ---: | ---: |
| `check_casing_option` 15 to 21 | 128 | 1 | 1 | 127 |
| `check_override_casing_option` 23 to 36 | 2,048 | 136 | 136 | 1,016 |
| `check_casing_insensitive_option` 38 to 43 | 128 | 128 | 128 | 0 |
| `check_casing_insensitive_option_hard` 86 to 93 | 128 | 50 | 50 | 0 |
| **Total** | **2,432** | **315** | **315** | **1,143** |

The literal tests vary the case of seven ASCII letters, keeping the space
fixed. Only the exact spelling passes with case sensitivity. All 128
variants pass with it disabled. Each override uses the same 1,024 strings
with ten letters. One permits either case on three inner letters (8
matches). The other permits it on the seven outer letters (128 matches).
The lookbehind checks all single ASCII characters and accepts the 52
letters except `f` and `F`. These are bounded pattern and input pairs,
including reuse of strings across patterns. They say nothing about general
Unicode folding, arbitrary patterns or longer texts.

In a separate review, all 12 original assertion inputs fell within these
sets. Enumerating the five patterns with Python 3.15.2 `re.ASCII`
gave the same 315 matches. Forcing case insensitivity changed the result
on 1,143 pairs. That comparison concerns only the five patterns.

## Scope of the contract

In `src/lib.rs`, the public setter at lines 1137 to 1141 delegates to
the documented option at 698 to 705. Construction at 1123 to 1128 and
689 to 691 reaches the parser at 1298. The flags assembled at 631 to
656 are combined by bitwise OR. The flag definitions in
`src/parse_flags.rs` lines 1 to 18 make bit 0 case insensitivity.
For any supplied mask, enabling the option must contribute that mask.
Disabling it must contribute zero, the identity for OR.

Each direct `--function` check on the untouched `src/lib.rs` rejected the
input (exit 2). The CLI reports ambiguous names from glob imports,
including the one at line 75. The four named targets are
`RegexBuilder::case_insensitive`, `RegexOptions::compute_flags`,
`RegexOptions::get_flag_value` and `Regex::is_match` (1453 to 1455).

Only `get_flag_value` at lines 623 to 629 has neither a receiver nor
references to the enclosing type or module. The script copies those bytes,
including the private signature and body, out of the impl and attaches
this postcondition without a precondition.

```rust
#[hax_lib::ensures(|result| (!flag_value || result == enum_value) && (flag_value || result == 0))]
```

The resulting standalone file is the proof subject. The script requires
an identical Rust input to hax, checks the audit and three kernel replay
logs with [the repository checker](../../ci/results.py), and compares the
two extracted function definitions. The negative control changes only
the disabled result at `src/lib.rs:627` from 0 to 1. Both extractions must
have the same specification and proof obligation hashes.

| Scope | Selected | Attempted | Verified | Unsupported | Open |
| --- | ---: | ---: | ---: | ---: | ---: |
| In the original file | 4 | 4 | 0 | 4 | 0 |
| Same set after isolating the one eligible item | 4 | 4 | 1 | 3 | 0 |
| Seeded control, counted separately | 1 | 1 | 0 | 0 | 1 |

The first two rows track the same four functions. One of four attempted
and one of four selected functions had a proof after isolation.
There were zero partial, timed-out, skipped or tool-error
outcomes in the completed runs. The two earlier lock timeouts are
described below.

The isolated original generated one contract obligation. `hax_mvcgen`
closed it with zero residual tactic goals. Lean replayed the theorem
`subject.get_flag_value.spec.proof` (exit 0), with only `propext`,
`Classical.choice` and `Quot.sound`. The JSON records the body,
postcondition and specification correspondence names. The three module
replays cover `Correspondence`, `Check` and `VerificableProof`. The
mutant left one local goal open for the same obligation (exit 1, zero
replayed theorems). An open goal alone cannot establish a defect.

The independent `test --pbt` run used seed 23 and a limit of 512 inputs.
The original passed 512 inputs in 2,443 attempts, including 1,931
duplicates and zero filtered inputs (exit 6). The mutant failed on the
first input. With the flag disabled and mask zero it returned 1 instead
of 0. The runner repeats that witness with `--replay v1-0000` and requires
the same input, failure kind and return value (exit 7 both times).

The tested link uses both Boolean values with each of the eight masks,
zero and `u32::MAX`. Those 20 comparisons check the isolated function
against the associated function in the crate. Separately, on the string
path the assembled mask must equal the sum of the enabled, disjoint bits.
All 256 combinations are tested. There is no proof of this link, flag
assembly, the builder or the regex engine. No handwritten model, Tokio
retry or controlled simulation is involved.

The seeded fault sets the case-insensitive bit even for disabled options.
The isolated version and the in-crate version still agree on all 20
comparisons. The independent flag check catches 128 wrong masks. Both the
original examples and the new properties fail in the first two rows only.
The other two tests already request case-insensitive matching. Count the
fault once across all detectors and runs.

## Reading the measurements

Both fresh runs had the same test results, input counts, extracted Lean
file hashes, theorem, open goal and replayed witness. No confirmed
upstream defect, known regression, unresolved mismatch or incorrect
contract was found in the sample. The seed, linker problem and lock
timeouts are separate observations.

One agent spent about 6 minutes on selection and the baseline, 13 minutes
on the adapter and initial trials, and 9 minutes reviewing the oracles,
checking the environment and retrying the control. The two fresh runs
then took about 12 minutes together. These are elapsed intervals including
waits, before final reporting. No human performed a conversion or an
independent review during the study.

| Stage in seconds | Before conversion | Run 1 | Run 2 |
| --- | ---: | ---: | ---: |
| Setup | 3.610 | 2.000 | 2.458 |
| Cold build | 22.487 | 15.740 | 37.156 |
| Warm build | 0.111 | 0.195 | 0.116 |
| Original suite | 9.730 | 7.359 | 37.722 |
| Automatic preview | | 0.095 | 0.098 |
| Four in-place checks | | 0.138 | 0.145 |
| Selected examples | | 1.141 | 4.506 |
| Added properties and link checks | | 1.648 | 4.289 |
| Selected examples on mutant | | 1.287 | 3.639 |
| Added checks on mutant | | 1.622 | 4.403 |
| Original PBT | | 1.934 | 4.421 |
| Original proof, audit and replay | | 157.286 | 92.764 |
| Mutant PBT | | 2.298 | 3.473 |
| Mutant PBT replay | | 1.441 | 2.472 |
| Mutant proof attempt | | 215.859 | 104.409 |
| **Sum before rounding** | **35.937** | **410.042** | **302.071** |

The original proof included 90.370 and 9.174 seconds in the dependency
interval described below. The mutant included 172.318 and 46.096 seconds.
The second cold build took 21.42 seconds longer and the original suite
took 30.36 seconds longer. This shared machine was running other jobs.
Two runs cannot establish a typical runtime.

After checking the archive, the runner fetches the locked dependencies.
The first build uses an empty target directory. The second build reuses
that target and the third command runs the suite. Setup includes the
archive transfer, checks, extraction, host lookup and dependency fetch.

```sh
cargo fetch --locked --target aarch64-apple-darwin
cargo test --locked --offline --lib --tests --no-run
cargo test --locked --offline --lib --tests --no-run
cargo test --locked --offline --lib --tests -- --test-threads=1
```

Native builds use two jobs, no incremental compilation, debug info set to
zero and stripping disabled for the dev and test profiles. The example and
property commands include any required recompilation. On macOS arm64
the two trials select `/usr/bin/cc` for the test harness. In an earlier
pilot the default GNU cc 15.2.0 build aborted on the first intentionally
failed assertion. The harness rejected the incomplete output. Changing the
linker for the temporary build let libtest report every failure. The
run before conversion used the original default and passed all 704 tests.

Both proof commands use `--edition 2021 --fresh --keep` with
`VERIFICABLE_INCREMENTAL=off` and a 300-second limit each. The runner
reuses dependencies and rebuilds the proof subject on every attempt.
The elapsed times include extraction and any wait for the shared
Lake lock. A separate interval from the Lean version log write to creation
of the packages symlink includes the wait and nearby setup. Two mutant
pilots reached the timeout while waiting for that lock (exit 124), before
Lean proof search. Neither supplies evidence for the negative control.

Wall times use a monotonic clock. Memory is the maximum RSS returned by
`wait4` for each command, in bytes. It does not sum concurrent processes.
The largest readings were 601.14 MiB before conversion and 2,347.88 and
2,348.92 MiB during the two runs. Both run maxima came from the original
proof. A separate disk check after building the added tests measured
about 294 MiB in the disposable directory, excluding preinstalled tools
and shared caches. The runner removes the native target before proving.

The separate library check passed with
`cargo clippy --locked --offline --lib --no-deps -- -D warnings`.
Adding `--tests --keep-going --message-format=json` before `--` gave exit
101 both before and after adding the cases. The primary file and line,
lint code, message and frequency matched for all 51 distinct diagnostics
across 11 upstream files. The new module introduced none.

## Reproduce

Run the offline check from a Verificable checkout with Python 3.12 or newer.
It checks the two observation sets, recomputes the denominators and prints
the individual timings. It does not rerun a prover. Use the full procedure
below to check fresh logs before the runner removes them.

```sh
python3 -B benchmarks/project/check.py
```

The reference platform was macOS 26.5.1 on `aarch64-apple-darwin`
(Apple M4 Max, 16 logical CPUs and 64 GiB RAM).
The measured CLI came from the unpacked 0.7.0 Cargo package at
`8414ca2ea395cace5d743ab0e47403aaabc15258` before publication. To repeat
with the published release, use the official stable Cargo and the pinned
proof tools. Use a trusted installation with existing hax and Lean
dependency caches. Initial tool and cache provisioning is outside the
measurement.

```sh
(
set -eu
rustup toolchain install 1.100.1 --profile minimal
rustup toolchain install nightly-2026-11-25 --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
elan toolchain install leanprover/lean4:v4.36.0
export ELAN_TOOLCHAIN=leanprover/lean4:v4.36.0
stable=$(rustup run 1.100.1 rustc --print sysroot)
tools=$(mktemp -d "$HOME/.verificable-study.XXXXXXXX")
trap 'rm -rf "$tools"' EXIT
export TMPDIR="$tools"
export PATH="$stable/bin:$tools/bin:$PATH"
cargo install --locked --root "$tools" --version '=0.7.0' verificable
cargo install --locked --root "$tools" --version '=0.5.1' cargo-hax
cargo verificable doctor
python3 -B benchmarks/project/measure.py --baseline
python3 -B benchmarks/project/measure.py > "$tools/repeat.json"
python3 -B benchmarks/project/check.py "$tools/repeat.json"
)
```

[The runner](measure.py) requires curl, a C toolchain, at least 8 GiB free
and a private temporary directory whose ancestors other users cannot write.
Each run fetches the pinned public archive, checks the hashes and uses its
own temporary Cargo home and target for the upstream crate. Only run trusted
code. Cargo executes build scripts and the tests locally.
