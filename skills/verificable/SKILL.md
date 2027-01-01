---
name: verificable
description: Turn requirements and Rust examples into tests and contracts. Check panic freedom and hax_lib contracts with Lean, generate property tests from preconditions, test concrete generics and Tokio code, and replay controlled async, thread and network simulations with Cargo.
---

# Check Rust with Verificable 0.8.0

For a Rust project or file, scan individual source files and select supported
functions and methods in place. Report exclusions and avoid claiming whole-project
coverage. Keep the implementation and contracts intact for the first run.
Never weaken a postcondition, strengthen a precondition, drop a target or
edit generated Lean to get a pass.

## Turn a request into Rust scenarios

You translate prose into Rust. Verificable checks the Rust. Ask the user
to settle ambiguities before coding. In the [refund demo](https://github.com/gosuda/verificable/blob/main/demo/refund/refund.rs)
three items cost 10,000 won after a coupon. Which return gets the last won?
What happens on zero or excess requests?

Once the merchant confirms cumulative rounding, write independent Rust
`#[test]` cases before writing the contracts or implementation. Each payout
brings the total to `floor(paid × returned / purchased)`.
Expect `[1,1,1]` to pay `[3333,3333,3334]`, `[2,1]` to pay `[6666,3334]`
and `[1,2]` to pay `[3333,6667]`. A cap of 10,000 alone would allow a
final payout of 3,333 in the first case. Check that rejection preserves
every field and the next payout. After all three items are returned,
another `refund(1)` must return `None` and leave `(paid, purchased, returned)`
at `(10000, 3, 3)`. Generalize the rule into contracts, then implement it.

From the Verificable checkout or unpacked crate, run
`cargo test --locked --test refund` (8 passed). With the CLI and proof
tools, `cargo verificable test --prove demo/refund/refund.rs`
reports `verified` for `cumulative` and `OrderLine::record_return`, and
`tested` for `OrderLine::refund` (1,000 inputs, exit 6).

## Check the contract against the requirements

Use a **heuristic soundness check** to find missing or misstated
requirements. This LLM review cannot certify the verifier's formal
soundness or completeness. Start with the user's request, docs, callers
and existing tests. Cite each rule's source. Flag conflicts and label
assumptions. Ask only when an ambiguity affects the outcome and blocks
the work. Never turn uncertainty into a new precondition.

Before reading guards or contracts, pick cases that would expose a mistake
shared by the code and contract. Record the inputs, initial state, expected
return and final state. Compare each prediction with the implementation and
[test the conditions independently](#test-the-conditions-independently).

- Does `requires` exclude a valid boundary or a request the function must
  reject safely? Reserve it for caller obligations.
- Derive `ensures` from the expected outcomes for success and rejection.
  Would it accept a wrong return, a missed update or a change to a field
  that must stay fixed? Could a retry pay twice? Try these outcomes even
  if the implementation never produces them.

In the [Quota example](https://github.com/gosuda/verificable/blob/main/demo/quota/quota.rs),
`try_reserve(1)` from `(5, 0, 0)` must return `true` and leave `(4, 1, 1)`.
This case catches `amount > 1` even when both code and contract use it,
the five existing tests pass and Lean replays the proof. Run
[`python3 ci/intent.py`](https://github.com/gosuda/verificable/blob/main/ci/intent.py)
from the Verificable repository root to reproduce the Rust checks.

Treat LLM judgments as hypotheses. Confirm each mismatch by tracing the
clauses or running a test. `open_goals` only means the proof is incomplete.
Check any proposed counterexample independently.
Lean checks the contract, and [source correspondence](#check-source-correspondence)
checks its translation. Neither proof establishes that the contract
captures the user's intent.

For a check-only request, report gaps without editing the project or
installing tools. For setup or repository fixes, write and run regression
tests as soon as the rules are clear. Assert independent results for normal
inputs, boundaries, rejections and retries as applicable so a mismatch fails
`cargo test`. Where useful, change only the implementation in a temporary
copy and check that the unchanged contract or test catches the regression.

## Test the conditions independently

A witness shows that one input satisfies `requires`. It cannot tell you
whether every promised input is still admitted. To check a proposed
condition, derive the domain and expected behavior separately from the
docs and callers. Run these standalone probes with the proof tools ready.
Each deliberately bad condition should leave a goal open.

1. **Does the domain imply the proposed precondition?** Suppose callers
   may increment every byte below 255. Check the proposed `x < 254` on
   that entire domain. Using it as the probe's own assumption would
   hide the boundary you need to check.

```sh
cargo verificable --json - <<'RS'
#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|ok| ok)]
pub fn admits_required_inputs(x: u8) -> bool {
    x < 254
}
RS
```

2. **Does every allowed result meet the requirement?** Make the result
   an independent input. A postcondition allowing any increase admits
   outputs the implementation might never produce.

```sh
cargo verificable --json - <<'RS'
#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|ok| ok)]
pub fn guarantees_one_step(x: u8, candidate: u8) -> bool {
    !(candidate > x) || candidate == x + 1
}
RS
```

For each `open_goals` result, check a concrete case independently.
Here `254` is a valid input the first condition rejects. At `x = 0`,
`candidate = 2` satisfies the second condition but the required answer
is 1. Also check the reverse direction on required outcomes so an
overly strict condition cannot reject a valid result such as `254 → 255`.
For mutable state, try a correct return with an incorrect final field.

As positive controls, change only the probe bodies. Use `x <= 254` in
the first and `!(candidate > x && candidate <= x + 1) || candidate == x + 1`
in the second. The two bounds leave exactly one possible byte, `x + 1`.
Each probe should replay one theorem about the stated implication.
Keep the independent Rust tests and verify the original function against
the reviewed requirements too.

## Bootstrap Verificable itself

For the `gosuda/verificable` source checkout, use the local binary and
library. Never add Verificable as a dependency of itself. Check the package
identity, `src/proof/evidence.rs` and its registration in `tests/verificable.rs`.
With proof tools ready, run `bash ci/bootstrap.sh` at the root. To set up
missing proof tools in an authorized environment, review the scripts and
run `bash ci/bootstrap.sh --install-tools` with rustup, elan, a C toolchain,
Git, curl, tar and zstd available. Both paths run the full suite. Use WSL
for proofs on Windows.

Check the replay for `complete_records`, `accumulate_goals` and
`complete_trace`. Only the accumulator needs a precondition. Check that
the caller rejects totals beyond the host's `usize` limit before adding.
Its postcondition requires that the total never decreases and the increase
equals the added goal count. Report the caller's boundary tests separately
from the proofs of these three functions. They leave log parsing, extraction
and the rest of the verifier outside the proof.

## Start with a scan

Check `cargo verificable --version`. Expect `verificable 0.8.0` for this guide.
The 0.3.0 verifier audited and replayed extracted contracts without the
[source equalities](#check-source-correspondence). Use the project's pinned
tools when compatible. Install missing tools only within the user's authorization.
The crate requires Rust 1.89 or later. CI uses 1.100.1. First inspect the
user's file. Scanning, registering and comparing registrations need no hax
or Lean. Substitute the real path for `packet.rs`.

```sh
cargo verificable scan --json packet.rs
cargo verificable doctor
```

`doctor` checks local tools offline. Exit 3 calls for reviewing the missing
prerequisites or platform instructions. It never installs tools or runs proofs.
Review `targets`, `excluded`, `blockers` and source byte ranges. Scanning
does not prove anything or check which parent modules and features Cargo
activates. Never report a syntax candidate as verified. Resolve blockers
and have the user review any change in scope. A synchronous helper can be
checked in an async project. Exclude `async fn`, async blocks and `.await`
from proof claims, even when the helper succeeds. They can be [tested](#test-an-async-function).

On Linux x86-64 GNU, Linux arm64 GNU and macOS arm64, install missing tools
in an authorized environment with Git, curl, a C toolchain, rustup and elan.
On Windows x86-64 MSVC, scan and init work natively. Use the same version
in Linux under WSL for proofs. Rerun the command or Cargo tests inside WSL.
Never silently install WSL or forward code elsewhere.

If 0.8.0 is not yet on crates.io, run the Verificable install command
from this version's checkout with `--path .` in place of
`--version '=0.8.0' verificable`.

```sh
rustup toolchain install 1.100.1 --profile minimal
cli=$(mktemp -d)
cargo +1.100.1 install --locked --root "$cli" --version '=0.8.0' verificable
export PATH="$cli/bin:$PATH"
rustup toolchain install nightly-2026-11-25 --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
elan toolchain install leanprover/lean4:v4.36.0
cargo +1.100.1 install --locked --root "$cli" --version '=0.5.1' cargo-hax
cargo verificable doctor
```

To skip the hax build on Linux GNU x86-64 or arm64 and macOS arm64, review
`ci/install-hax.sh` in a trusted Verificable checkout. It checks the official
archive's SHA-256 and needs `tar` and `zstd`. From that checkout's root, use
these commands in place of the last two lines, keeping the CLI on `PATH`.

```sh
tools=$(mktemp -d) &&
bash ci/install-hax.sh "$tools/bin" &&
export PATH="$tools/bin:$PATH" &&
cargo verificable doctor
```

First use takes several minutes, several GB and network access. cargo-hax
manages Charon and Aeneas. No separate backend or SMT solver is required.
External tools run without a sandbox. Use a disposable isolated environment
with trusted caches and no credentials for untrusted inputs.

For Verificable 0.8.0, distinguish locked downloads from offline builds.
Only the Cargo download receives registry credentials from the environment.
Verificable checks its own Rust dependency archives against pinned hashes.
If a Cargo setting blocks a proof, report the exact file and setting. A
separate `CARGO_HOME` with the required archives can avoid the conflict.
Do not edit global settings. Project discovery checks both Cargo home
configuration files for `env`, `include`, `build.target-dir` and
`build.build-dir`. Inventory and test builds also constrain compiler
settings such as wrappers, flags, targets and profiles. Use a separate
`CARGO_HOME` with the project's cached dependencies if a setting conflicts.
Review the checkout's Cargo files, selected executables, build scripts,
mirrors and dependency patches. An external patch can prevent reuse.
The pinned archive checks cover Verificable's own dependencies.
For trusted tests that rely on ordinary environment inputs, explicitly
list names in `VERIFICABLE_TEST_ENV`, for example
`VERIFICABLE_TEST_ENV=STRICT STRICT=1 cargo verificable fault --run`.
This applies to `fault`, `mutate`, generalization tests and the `check`
baseline. Do not opt in credentials or print secret values.

For user-wide installation with Node.js and Git, use a POSIX shell to run
`DISABLE_TELEMETRY=1 npx skills add gosuda/verificable --skill verificable --global`.
In Windows PowerShell, set `$env:DISABLE_TELEMETRY = '1'` and run
`npx.cmd skills add gosuda/verificable --skill verificable --global`.
Choose compatible agents. Alternatively, save [the skill from GitHub](https://raw.githubusercontent.com/gosuda/verificable/main/skills/verificable/SKILL.md)
or the output of `cargo verificable --print-skill` as `verificable/SKILL.md`
in a supported skills directory. The 0.8.0 CLI bundles this guidance.
Older CLIs export their own snapshots. Use GitHub for the latest
skill. Preserve existing files. Each Cargo package opts into tests separately.

### Locate a broken precondition

If `scan --json` reports `panics_on`, read `targets[].precondition.panic`.
Check the indicated operation and kind against the concrete input. Slice
the original UTF-8 bytes with `[start,end)`. Do not invent a position when
`range` is `null`. Keep the independent satisfiability verdict.

For a named scalar caller, run
`cargo verificable test --pbt --check-calls --function route --json calls.rs`.
This checks the helper's precondition when the caller reaches the call.
An ordinary caller property can pass all 256 `u8` inputs while the second
call passes 20 to a helper that requires `x < 20`. Report the arguments,
caller, callee and byte range from `failure.call`. Reproduce with the same
flags, edition and `--replay TOKEN`. Record unvisited sites separately.

Run `cargo verificable --inspect --function route --json calls.rs` for new
Lean evidence. With an open goal, check `open_goals.origin` and each
obligation's declaration, kind, target and path. In an inventory, read
the corresponding row. Distinguish a caller's `calls` goal from a helper's
`spec` goal. `precondition_sites` lists candidates. Use a concrete execution
to identify a failing call. Keep `unknown` when attribution is unavailable.

On success, review `inspection.declarations` for the exact theorem types,
definition values, dependencies and axioms. Compare the extracted precondition
and the source-correctness statement to the reviewed requirement. Preserve
named or partial scope. Keep listings local unless sharing source is approved.
Inspect one verification at a time. A failed group discards the entire
listing. If an extracted loop helper conflicts with a selected function,
use separate named checks and preserve their individual scopes.

## Verify the file

Scan inputs up to 2 MiB and 262,144 tokens. Excessive nesting and reserved
Lean names can also block verification, for example `ok` anywhere, a function
called `spec` or a type called `Unit`. Report the declaration that the blocker
names. Rename it only with the user's agreement.
Match the package edition, including `edition.workspace = true`. For a
Rust 2021 file use `cargo verificable --edition 2021 packet.rs` or
`cargo verificable test --edition 2021 --prove packet.rs`. Check
`edition` in JSON. Standalone proofs default to Rust 2024. Rust 2018
supports testing only.

Keep a separate record of the requirement, accepted and rejected examples,
the build configuration, the selected Rust functions and any model used.
Before accepting a contract, challenge it with an incorrect implementation
in a disposable copy. For a refund of the smaller of two amounts, both zero
and the full payment satisfy `r <= paid`. Check `(10000, 100) -> 100` against
the independent rule. Try each guard both ways. A precondition witness says
nothing about whether all intended inputs remain admissible. Separate a
missing oracle, an unreachable guard and a search that ran out of budget.
Report trusted assumptions and gaps, including real I/O or unmodeled state.
Only attribute a Lean result to its audited target. A simulated history or
a hand-written model needs a separate check against production behavior.

Use lowercase ASCII function names and scalar `u8`, `u16`,
`u32`, `u64` or `bool` values. Free functions need at least one parameter
and a scalar return. Put up to 128 scalar references before any by-value
inputs. Mutable borrows must be exclusive. Shared inputs may coincide.
Check the result and each `*future(x)` after the borrow ends. In the
postcondition `*x` is the input value. Access each place directly.
Exclude explicit lifetimes, reborrows, local aliases, escaping references,
explicit `requires` and helper calls. Replay earlier failures with
`test --function NAME --replay TOKEN FILE.rs` even after a function
becomes eligible for proof. Run the proof separately.
For [nested receivers](https://github.com/gosuda/verificable/blob/v0.8.0/tests/borrow/amount.rs),
use same-file named structs up to 16 levels with at most 128 scalar leaves.
Inherent methods can read or update named scalar fields, or act as
associated functions. Some getters also support same-file enum fields.
For `&mut self` inspect the returned value and every field after the
borrow ends. Use `#[hax_lib::attributes]` on a contracted impl.
`self.field` means input state and `future(self).field` means final state.

When `normalized_postcondition` is true, inspect the original predicate
and its Lean correspondence. For example, `r == (y == 0 || x % y == 0)`
compares a Boolean result with a guarded remainder on two unsigned inputs
of the same width. Only the temporary extraction copy is rewritten.

Verify the original path. Use `cargo verificable --function create_tx_sequence tx.rs`
or `cargo verificable --function Reading::get src/lib.rs` to check a named
target in place. Report its source name, extracted wrapper and exclusions.
Bare `cargo verificable FILE.rs` attempts all eligible targets.
Use `--strict` for standalone files of free functions without calls.

For [same-file calls](https://github.com/gosuda/verificable/blob/main/cases/chain.rs),
run `cargo verificable scan --json --function quote cases/chain.rs`, then
`cargo verificable --function quote cases/chain.rs`. Include every reachable
helper in the review. Check the separate proofs for `quote`, `price` and
`cap`, the argument and result mapping, and the precondition at each reached
call. Keep direct calls to scalar free functions by value. Imports, qualified
paths, recursion and calls inside contracts can block verification.
Verificable can resolve integer `min` and `max` in a body with one primitive
type throughout. Use `u8`, `u16`, `u32`, `u64` or unconditional `i8`. Verify
both operands, including overflow in the one that loses. Keep other methods
such as `clamp` unchanged and report exclusions.

For a [counter loop](https://github.com/gosuda/verificable/blob/main/ci/loops.sh),
keep the original body and preconditions. One unsigned argument supplies
the bound. Start the single mutable counter at a literal or a second
argument of the same type. Use `while i < bound { i += 1; }` or a descending
`>` and `-=` with a literal step, then return the counter. The proof checks
the invariant and termination. Never execute a stalled loop to test it.

For the [two-variable rule](https://github.com/gosuda/verificable/blob/v0.8.0/tests/balance/count_on.rs),
start an unsigned index at zero and a same-width balance at the sole input
`n`. Compare `i < n` or `i + step < n`. Add a literal step and subtract a
literal amount once each in either order. Return the index or the balance.
Check conservation, strict descent, machine arithmetic and the exit rule.
Nested loops and iterators remain outside this proof rule.

External constants or calls, aliases, arbitrary macros, unsafe code, other
loops and generics fall outside the subset. Use [`cargo verificable test`](#test-code-that-lean-cannot-check)
for loops, unsafe code, concrete generic calls and async functions.
Use integration tests for calls and concurrency tests for threads. A sequential retry
test should also check post-state. In the [Quota example](https://github.com/gosuda/verificable/blob/main/demo/quota/quota.rs)
a stale cancellation returns false and preserves the total even when it
incorrectly releases a newer reservation.

- With no annotations, `mode=panic-freedom` checks every input for panics.
  Verificable adds a true postcondition to a temporary copy. For example,
  `if x < 255 { x + 1 } else { x }` guards a byte addition. Unconditional
  addition overflows at 255. This mode cannot infer a packet length policy.
- For `mode=contracts`, give every function a `#[hax_lib::ensures]`
  and optionally a `#[hax_lib::requires]`. Mixed modes, unsupported explicit
  contracts and lone preconditions fail. Require this mode for functional guarantees.

Inspect each `precondition`. Report `absent` as unconditional and `witness`
as one satisfying assignment. A witness cannot justify a caller restriction.
`impossible`, `panics` and `unknown` block verification with exit 2. Report them
separately. `panics` means the condition itself overflows or divides by zero, such
as `x + 1 > 0` at `u8::MAX`. Give the input in `panics_on` and whether another
input satisfies the condition (`satisfiable`, `null` if not established). For
`unknown`, report the reason. The bounded check may hit a limit. Review assumptions
against callers. Never narrow inputs to bypass this check or claim a Lean existence proof.

Report `normalized_postcondition=true` when present. It marks an equivalent
conditional for a typed Boolean equality in the temporary Rust input to hax.
Check the original source and `--keep` copy separately.

Use the actual path in place of `packet.rs`. Run the command directly so
its exit status is preserved. For a path starting with a dash, use
`cargo verificable -- -case.rs`.

```sh
cargo verificable --json packet.rs
```

Check `exit_code` against the process status. Require `verified: true` and
the expected `theorems` and `replayed` count. Only `file_verified: true`
covers the file. A `--function` proof covers one target. A `partial` result
keeps any replayed theorems but sets both flags false. A scan never proves a
target. Missing or malformed output is inconclusive.

For a standalone example, save this as `packet.rs` in a fresh directory.
Require an increase of exactly one for bytes below 255. A check for a
larger byte alone would let 0 map to 2. Accept lengths 1 through 4096
inclusive and reject every other `u32` length.

```rust
#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|result| result > x && result == x + 1)]
pub fn increment(x: u8) -> u8 {
    x + 1
}

#[hax_lib::ensures(|accepted| accepted == (length >= 1 && length <= 4096))]
pub fn valid_length(length: u32) -> bool {
    length != 0 && length < 4097
}
```

### Check source correspondence

For a direct proof, inspect each `theorems[].correspondence`. Expect
theorem names for `body`, `post` and `spec`. The `pre` field is `null`
without `requires`, and `layout` is `null` for free functions. Otherwise
check their theorem names too. Direct text output shows
`correspondence=proved`. Count one replayed contract theorem per target.

Verificable reads the selected items and types from the original Rust
with `syn` and generates a model separately from the temporary hax input.
Lean proves that the extracted body and predicates match that model as
`RustM` functions on **all inputs**. This covers checked arithmetic, control
flow, possible panics, return values and final state. Postconditions must
agree for every candidate output.
The audit checks structure and argument order. Lean also proves that the
actual `.spec` requires a successful body and a true postcondition whenever
the precondition holds. At 255, both models of `increment` panic. The
contract promises success only for 0 through 254.

For an extra expression proof, use `--inspect --json`. Look for
`semantic_correct` for each relevant target in `inspection.declarations`.
Check `semantic_body`, optional `semantic_pre`, `semantic_post`, their
`_compile` equalities to the comparison model and their `_iff` equivalences
to extracted outcomes. These checks include panic paths even outside the
guard. Only the final contract assumes the guard. Do not add these
supporting theorems to the number of contracts replayed.

The extra reader handles single-expression free functions on named
`bool` and same-width `u8`, `u16`, `u32` or `u64` arguments. It models
checked arithmetic, comparisons, short-circuit operators, `!` and
`if` with `else`. Boolean order is `false < true`. Comparisons evaluate
both operands. For a Boolean-only signature, explicit integer literals
can supply one unsigned width across the body and predicates. Without
a postcondition, report only freedom from panics. A nested comparison
like `a <= (x + 1 > 0)` can cause a Lean `Prop` and `Bool` mismatch with
hax 0.5.1. Report a build error and zero replayed theorems in that case.
A method, local binding, call, reference, loop, mixed
width or unresolved literal can leave only the ordinary source check.
The independent rules start from a generated syntax tree. Selection,
parsing and the construction of that tree remain trusted.

Keep these claims separate from sampled tests. Report unsupported forms
and failed equalities as unproved. An exit 3 at `correspondence` calls for
checking `correspondence.log`. It cannot by itself diagnose a hax bug.
The proof relies on selection, parsing, the source interpreter, scalar
and Aeneas models, toolchain, imports, audit and Lean kernel. It covers
neither arbitrary Rust nor compiled binaries.

## Test code that Lean cannot check

Use `cargo verificable test` (introduced in 0.2.0) for supported functions
that `scan` excludes because of loops, unsafe code, `async` or slices. It runs
`requires` and `ensures` as property-based tests without hax or Lean. Only run
it on trusted code. It can call `fn main()` too.

```sh
cargo verificable test
cargo verificable test --json
cargo verificable test --json src/search.rs
```

Without a file, the nearest `Cargo.toml` determines the scope. At a
workspace root, the command selects Cargo's default members whether
the workspace is virtual or the root defines a package. From a non-root
member, it selects only that package. It reads each package's edition,
starts at library and binary targets and follows
`mod part;` to `part.rs` or `part/mod.rs`, including nested declarations and
literal `#[path]` attributes. It checks these files separately and skips
`#[cfg(test)]` modules, examples, benchmarks and ordinary Cargo tests.
Project mode also runs [registered scenarios](#register-simulations-with-cargo).
That step builds a Cargo integration target and can run build scripts,
macros and test code. Use trusted projects with a current lockfile and
cached dependencies.

For `scope` equal to `project`, read every entry of `files`. Report its `path`,
`edition`, `status`, `targets` and any `error`. An `empty` file is harmless.
Missing or conditional modules, functions in inline modules and functions
that need another file, a `crate::` path or arbitrary dependencies can leave the run
`incomplete` (8). If there is nothing to test or prove anywhere, expect exit 2.
A timeout (124), tool error (3) or input error (2) can take priority over
a failing input (7). Check all results. One `--timeout` covers the project.

A file path limits the test to that file. It does not follow `mod part;`.
Use a file with `--function`, `--replay`, `--keep` or `--edition`. For a single
file the default edition is 2024. Add `--edition 2018` or `--edition 2021`
when needed. `init --test` still registers one file per package.

`test --prove --json` reports statuses without the direct proof's theorem
list. In a mixed file, Verificable checks the selected bytes against the
original and interprets that original even when it omits tested functions
from proof selection. If a required test is incomplete, proofs in that
file stay `proof_required`. Report the shortfall. When proof work starts
with `test --prove --keep NEW_DIR FILE.rs`, check `NEW_DIR/proof/` if file
tests ran first, otherwise `NEW_DIR/`. A function selection always
leaves `file_verified=false`.

`verified` means that Lean proved the function for every allowed input. `tested`
means that no input that ran failed. Never report `tested` as a proof or as
correct for all inputs. Say which functions were only tested, with `methods`,
`inputs`, `filtered`, `unchecked`, `exhaustive`, `max_length`, `seed` and `edition`.
For `cancellation`, also report `dropped_waits` and `waits`.
No slice, vector or string is longer than `max_length`. With
`property: "panic_freedom"`, no contract was checked, only panics, overflow, crashes
and inputs that run for more than 10 seconds.

| Class | Required methods |
| --- | --- |
| `loop` | `pbt` |
| `unsafe` | `pbt`, `miri` |
| `async` | `pbt`, `schedules`, `cancellation` |
| `other` | `pbt` |

A function in several classes needs every applicable method. For
[real Tokio](#test-an-async-function), `schedules` and `cancellation`
can both be `not_applicable`. Report their reasons and claim no coverage
for them. `miri` repeats inputs in
Miri to find undefined behavior behind a correct result. Without the pinned
nightly and its `miri` and `rust-src` components, unsafe code stays `incomplete`
with `missing: ["miri"]`. Install them only when authorized. Never report unsafe
code as tested without Miri. State the safety conditions of an `unsafe fn` in
`requires`, from its safety comment. Unsafe code in a macro, a trait or the contract
counts too.

In `ensures`, `x` is the value before the call and `future(x)` the value after it.
Use `future` for a `&mut T` argument and for a shared one that can change, such as
`&Cell<T>`, `&Mutex<T>` or an atomic.

Two arguments of the same type can be the same object if the function can change
them through a shared reference, and the caller can keep a clone of an `Arc<T>`.
`called as` in `failure.input` shows such a call. Exclude it with
`requires(!std::ptr::eq(a, b))` or `requires(Arc::strong_count(&x) == 1)` only if the
requirements or every caller guarantee it.

A method that is `not_applicable` has a `reason` and is not required. Report the
`notes` of a function. They say what its result does not cover.

Follow the exit code.

- **0** means that Lean proved every selected function. It needs `--prove`.
- **6** means at least one function or registered scenario was tested
  and nothing failed.
- **7** means that a test found a failing input, or one that ran for more than 10
  seconds. For registered scenarios, `failure.reproduced` is false on
  discovery. Check [what `--dst-replay` repeats](#register-tokio-scenarios)
  before reporting a reproduction. For a file test, false means a new
  process could not confirm the same failure kind on that input. Keep
  the observed failure and look for timing or state outside the
  arguments. Read `failure.kind`, `failure.input`
  and `failure.message`. Compare the input with the requirements first. Fix
  the function if the input is allowed and the result is wrong. Change a
  contract only if the requirements say something else. Add the input as an
  ordinary regression test.
- **8** means that the result is incomplete. Read each target. For
  `proof_required`, add `--prove` or prove it with `--function NAME`. For
  `incomplete`, read `missing` and the method's `reason`. A missing `cancellation`
  usually needs an [invariant](#test-an-async-function). If `requires` filters
  out too many inputs, report it. For `unsupported`, report the reason or
  test the function in another way. `outer::inner` is a function inside another one.
  Its contract was not checked, even if `outer` is `tested`. Propose moving it to
  the top level.
- **124** means that the time limit of the whole run ended.
- **2** and **3** have the same meaning as for proofs. A file selection
  containing only `unsupported` functions exits 2. Earlier failures stay
  in the result.

To repeat a file test, use the reported function, edition and replay token.
It reuses generator choices and checks `requires` again. Changing argument
types can change the input. Shuttle repeats call order and dropped calls.
Real Tokio retries the input only. Keep tokens private.

```sh
cargo verificable test --function find --replay v1-0104 src/search.rs
```

It exits 7 while the input still fails. When the input passes it exits 8, because one
input does not test the function. Run the whole test again after the fix.
Use another `--seed` to try other inputs, orders and dropped calls. Preserve
the code, generator, limits and seed to repeat the same draws.

### Measure generated code coverage

Use `cargo verificable test --coverage --seed 82 --json FILE.rs` or
omit the file for a project. Add `--lcov NEW_FILE` for line export and
check `lcov.status`. Keep the normal exit policy. Read `code_coverage`
at target, file and project level. Report `lines` and `regions` with
denominators, `methods` and inclusive original `uncovered` ranges.
Quote the reason for `incomplete`, `unavailable` or `not_run`. Never
convert absent counts to zero. Use the active compiler's
`rustup component add llvm-tools-preview` if the tools are missing.
Measurements bypass reuse. After the requested checks, passing native
tests run again with the same seed within the remaining time. Functions
and contracts can repeat external effects. A mismatch in input events
makes the measurement incomplete. LCOV can contain just the measured
subset. Check the JSON status even after a successful export. Counts
exclude contracts, the generated harness, Miri, replay, shrinking, call
guards and registered scenarios. If a contract can reach the measured
code, attribution can be incomplete. Use `cargo llvm-cov --tests` for
ordinary tests and registered simulations.
A hit shows execution only. Check assertions independently.

### Test a concrete generic function

For a top-level `fn id<T: Copy + PartialEq>(x: T) -> T` in `id.rs`, use
`cargo verificable test --function 'id::<u8>' id.rs`. Supply a type and a
literal const as in `'first::<u16, 4>'` when the function needs both. Use
the same concrete name with `--replay TOKEN`. Rust checks the bounds.
Confirm `property=contracts` if checking a postcondition. A pass covers
only that instantiation, even with `--prove`. Report missing arguments,
unsupported input types and compiler errors.

File tests can discover direct calls like `id::<u8>(x)` in ordinary
non-generic top-level functions. Inspect the distinct names in `targets`
and report any `unsupported` calls alongside the tested instances.
Discovery skips callers with local items or conditional compilation.
Do not infer instances from `id(x)`, macros or other modules. A wrapper
tested on its own does not check the generic function's contract.
For one concrete registration, use
`cargo verificable init --test --function 'id::<u8>' id.rs`. Check
the original header, concrete name and required methods in the
generated test. Registrations with concrete instances need the 0.3.1
library or later, including instances found in a file.

### Generate inputs from a precondition

Run `cargo verificable test --json FILE.rs` to inspect the input generator
introduced in 0.3.0.
Read each target's `generation` and `notes` and the method's `attempts`,
`guided`, `filtered`, `duplicates` and `inputs`. The text report shows the
same counters. A guided candidate can still be rejected.

- `direct` uses the whole supported condition. For example, two `u64`
  arguments each in `1..=9999` with `a + b == 10000` can be drawn and
  shrunk together while preserving the sum.
- `partial` uses a safe prefix, then filters. In
  `x > 0 && x.count_ones() % 2 == 0`, the prefix guides the draw.
- `filter` tries ordinary inputs when no prefix works, as with
  `x.count_ones() % 2 == 0` alone. Full enumeration and file replay
  also filter their original inputs even when sampling could be guided.

Every candidate still faces the original Rust predicate in source order.
Boundary probes check raw limits and the edges inside supported guards,
including opposite limits of nonadjacent arguments. They can expose
overflow or indexing a slice before checking its length, even with
`--cases 1`. Report `requires_panicked` separately from a rejected input.
For a sampled file test, `--cases N` requests at least N distinct
accepted inputs. Probes can take the count above N. If the limit of
20 × N attempts leaves probes unfinished or too few distinct inputs,
report incomplete coverage. Only full enumeration of the original
argument types warrants `exhaustive`. Keep the original order of the
contract even if changing it would improve the generation statistics.

Never narrow `requires`, weaken `ensures` or `cancel_invariant`, lower `--cases` or
remove a function to get a pass. Never rewrite a function to move it out of the
proof language.
When a type has an invariant that its private fields must satisfy, state it in
`requires` and cite where the code or the docs establish it.

`cargo verificable init --test` registers `tests/verificable_tested.rs`. It runs the
tests and proves the provable functions, so it needs the proof tools if
the file has any. It fails if a header changes, or a function, type, constant, macro
or import that a contract uses. Review that change as a change of the contract, then
delete the file and register again.

### Check input coverage and distinct failures

For a synchronous file sample, add `--classify 'large=x>=100'` and
`--cover large:1/10` to `test --pbt --function NAME FILE.rs`.
Use `--cover large:3` for a minimum count. Each input can match multiple
labels. Read `distribution` on the selected target. Exclude duplicates,
rejections, replays and reductions. An unmet requirement gives exit 8.
Keep this separate from LLVM source coverage.

`--target 'x+y'` steers draws toward higher scores after mandatory probes.
Read `search.best.score` as decimal and keep its replay token. Use by-value
Boolean or integer inputs up to 64 bits with unshadowed primitive names,
comparisons and checked i128 arithmetic. Undefined scores or labels make
a pass incomplete. Never
infer an optimum or an unbiased probability from this search.

Use `--max-failures N` (1 to 16) for separate failure kinds and panic
sites. Inspect `failures`, `unstable` and `unconfirmed`. Replay every
confirmed token on its own. These options share one budget and exclude
Miri, async, explicit replay, `--coverage` and `--check-calls`.

Run the `distribution`, `stateful_refunds` and `targeted` examples with
`cargo run --locked --example NAME`. Separate input and path frequencies.
Only use `Mode::Iid` for a predeclared number of independent draws from
one distribution with replacement. In a state machine, carry real
outputs to later commands in `stateful::Bundle`, replay the shortened
commands and decisions, then run the same case on the fix.

### Test an async function

For self-contained code, run `cargo verificable test --json FILE.rs`
first. Read the actual `methods`, reasons and `notes` for each target.
For supported uses of `tokio::select!`, `tokio::spawn`, timers or
`tokio::sync::mpsc`, `pbt` runs one call per input on real Tokio.
The same limit applies to async functions that reach generic code.
An isolated file assumes `tokio` is the pinned Tokio 1.55.1. Check
the package's dependencies separately. Project discovery can reject a
conflicting Cargo alias, path or Git dependency.
File tests start with time running on a fresh current-thread runtime.
Use `tokio::time::pause()` before `advance` and `resume`. Await child
tasks to propagate their failures. A `cancel_invariant` here checks
only completed calls.
Even exhaustive arguments do not cover branch order, task schedules
or cancellation. Use [registered scenarios](#register-tokio-scenarios)
to test project dependencies or to control specific choices.

For the Shuttle subset, `pbt` makes one call per input.
`schedules` makes two or three calls on the same
`&T` and `Arc<T>` arguments and switches between them at every `.await`, lock and
atomic operation. `cancellation` drops calls at any of their waits, as a timeout or
`select!` in the caller does. Read `orders` for the number of different orders
that ran. They are never all possible orders.

The dropped calls are a sample too. `waits` is the most waits of one call and
`dropped_waits` the number of them at which a call was dropped. A defect at another
wait is missed. If `dropped_waits` is smaller, run again with `--cases` at a few times
`waits` and with another `--seed`, and report both numbers. `exhaustive` for `pbt` only
covers the arguments of one call, never the orders or the dropped calls.

A dropped call returns nothing, so `ensures` says nothing about it. Write what must
hold afterwards in exactly this form above the function. A normal build ignores it.

```rust
    #[cfg_attr(any(), verificable::cancel_invariant(total(self) == old(total(self))))]
    pub async fn transfer(&self, amount: u32) -> bool {
```

A name means the state after every call ended or was dropped. `old(...)` means the
state before the first call. Only `&T`, `&mut T` and `Arc<T>` arguments can appear.
Read a tokio `Mutex` with `try_lock().unwrap()`, because no call holds it then.

In `ensures`, a shared argument has the value from the start of this call, and
`future(x)` is the current one, which other calls can have changed. If another call
holds a lock that `ensures` reads, the run counts as `unchecked` and not as an input.

Derive the invariant from the requirements, not from the code.

1. Find what a caller may still rely on after a timeout, in the docs, issues
   and callers. Examples are a total that never changes, a slot that is
   either free or owned, and a counter that never goes down.
2. Write the condition so that it also holds when a call finished. The number of
   dropped calls is unknown, so do not claim that nothing changed.
3. Check that a wrong final state violates it. A condition that is always true
   tests nothing.
4. If no source says what must hold, report `cancellation` as missing and ask. Do
   not guess an invariant that the code happens to meet.

Do not import Shuttle or add it to `Cargo.toml`. Keep the ordinary types. The Shuttle test
program replaces `Mutex`, `RwLock`, `Condvar` and `atomic` from `std::sync`,
`tokio::sync::Mutex` and `tokio::task::yield_now`. The first such test can
download a pinned Shuttle. If that fails, `schedules` and `cancellation` are missing.

Standalone tests still reject `std::thread`, `thread_local!` and types
from `std::sync` such as `mpsc`, `Barrier` and `OnceLock`. Shuttle also
excludes timed `Condvar` waits and `extern crate`. Keep files, sockets,
child processes, mutable statics and arbitrary external macros out of
standalone tests.
Report the reason. Do not replace a type only to make the test run. If such code
is wrapped around a part that you can move into its own `async fn`, propose
that and test the part.

For a `deadlock` or a failure in `schedules`, read `order`, which names the call that
ran at each step. For `cancellation`, read `dropped`. Check whether the requirements
allow that order or that drop before you change the code. If the program only uses a
runtime with one thread, a switch between two `.await`s cannot happen there.

## Explore schedules with the Rust library

Shuttle file tests sample overlapping async calls. They reject `std::thread` and
sockets. To model concurrency, use the 0.8.0 library in a Rust test or
register a scenario below. The CLI never intercepts arbitrary threads
or network traffic. Define the expected result independently and check
both the return values and state after each step.

- For a deterministic model, implement `verificable::testing::schedule::Model`.
  Give each runnable operation a stable ID and start fresh on every path.
  Use `schedule::explore_bounded` with explicit path, sample and step limits.
  A step must return on its own. Report failures and interruptions separately.
  Claim all paths for an input only when `exhaustive()` returns true.
- To vary inputs and schedules together, use `testing::cases::Cases::fixed`,
  `Cases::any` or `Cases::generate`. Call `prepare()` once to share inputs.
  Pass a versioned model ID, a constructor and an observer to `Batch::check`.
  Include every relevant field in the observation. Report the input count,
  rejected inputs, paths, samples and status. Use `Batch::check_with_sampling`
  to count actual seeded starts and completed or failed seeded paths. The
  first two samples per input use round robin. Check `dst.seeded_starts`
  and `dst.seeded_samples` in registered model, threads and sim reports.
  Under a shared limit the systematic prefix can shrink to retain samples.
  A different seed cannot affect a run that never starts a seeded path,
  assuming the same fixed inputs. Real Tokio has no controlled schedules.
  `Passed` covers the admitted
  fixed inputs. `Sampled` covers only the inputs and orders tried. Check
  `report.interruption` even if an earlier failure took priority. Distinguish
  `Budget` (an input could not start), `PathLimit` (incomplete coverage),
  `StepLimit` (work still runnable), `Blocked` (all waiting), `Diverged`
  (changed choices) and `External` (no cause from the runner). An empty
  batch, too few valid inputs, an interruption or a tool error cannot pass.
- For a supported Rust scenario, pass its source to `testing::threads::compile`.
  It accepts one scoped thread group calling the same worker on one
  `AtomicU64` with `SeqCst` operations or one `Mutex<u64>`. Use
  `explore_batch` to vary the initial value and per-call amounts. Check
  approval flags as well as the balance. Two refunds can leave the expected
  balance even when both were approved.
- For retries, implement `testing::network::Protocol` and start a fresh
  `Simulation` for each path. Test virtual timers, loss, delay and duplicate
  delivery. Keep the request ID on retry and check that it debits only once.

### Choose a search budget and validate independence

Start with `schedule::Limits::default()` for a single controlled model.
If branches remain after 4,096 DFS paths, the scheduler reserves two round
robins and 126 seeded samples. `Cases` also applies its total input budget.
Record actual seeded draws and interruptions. Repeat across seeds and
compare against exhaustive enumeration on a smaller instance.

Use `testing::schedule::reduction::explore` only with finite deterministic
models, stable IDs and independent clones. Implement `reduction::Model`.
Declare `Read` or `Write` only if distinct keys or two reads commute and
preserve enabledness, monitors, future choices and failures. Default to
`Access::Unknown`, especially for timers, cancellation, loss or external
effects. A false declaration can hide a bug. The reduction uses sleep
sets and ignores the sample budget. Bound wall time separately. Record
`paths`, `steps`, `pruned`, `fallback` and `truncated`. Exhaustion is relative
to the declared independence relation. Save concrete decisions and
observations and compare both with ordinary `schedule::replay`.

On Linux in a Verificable checkout, use `python3 -I ci/schedules.py --smoke`
or `--full` with the release example's dependencies cached. Inspect
`python3 -I ci/schedule_report.py target/schedules.json`. Report the
denominator including misses and limits, plus replay and build costs.
Keep real Tokio input retries separate.

### Reproduce a failure in a consumer project

In a new Rust package, run `cargo add --dev 'verificable@=0.8.0'`. Save
this test as `tests/retry.rs` and run `cargo test --test retry`. The first
debit has already happened. If the timeout wins the race with the reply,
this deliberately broken model pays again. The test passes when it
reproduces that defect on both the original and reduced amounts.

```rust
use verificable::testing::{
    cases::{Cases, Failure, Generation, ReplayError, Status, requires},
    schedule::Model,
};

struct Retry {
    amount: u32,
    paid: u64,
    waiting: bool,
}

impl Model for Retry {
    type Id = bool;
    type Failure = String;

    fn runnable(&self) -> Option<Vec<bool>> {
        self.waiting.then(|| vec![false, true]) // reply or timeout
    }

    fn step(&mut self, timeout: bool) -> Result<(), String> {
        self.waiting = false;
        if timeout {
            self.paid += u64::from(self.amount);
        }
        if self.paid > u64::from(self.amount) {
            return Err("duplicate debit".into());
        }
        Ok(())
    }
}

#[test]
fn replay_duplicate_debit() {
    let start = |&amount: &u32| Retry {
        amount,
        paid: amount.into(),
        waiting: true,
    };
    let observe = |r: &Retry| (r.paid, r.waiting);
    let zero = Cases::fixed([0]).check("retry-v1", start, observe);
    assert_eq!((zero.status, zero.paths), (Status::Passed, 2));
    let allowed = || requires!(|amount: u32| amount <= 10_000);
    let report = allowed().check("retry-v1", start, observe);
    assert_eq!(report.generation, Some(Generation::Direct));
    assert_eq!(report.status, Status::Failed);
    let first = report.first_failure.unwrap();
    let smaller = report.shrunk.unwrap();
    type Saved = Failure<u32, bool, String, (u64, bool)>;
    for (record, amount) in [(&first, 10_000), (&smaller, 1)] {
        let saved = Saved::decode(&record.encode().unwrap()).unwrap();
        assert_eq!(allowed().accepts(saved.input()), Ok(true));
        let end = saved
            .replay_for("retry-v1", &amount, start, observe)
            .unwrap();
        assert_eq!(end.paid, 2 * u64::from(amount));
    }
    assert!(matches!(
        first.replay_for("retry-v1", smaller.input(), start, observe),
        Err(ReplayError::Input)
    ));
}
```

Use `requires!` for a pure, deterministic expression. With multiple
arguments it generates tuples. For example,
`requires!(|xs: &[u8], i: usize| !xs.is_empty() && i < xs.len())`
generates a vector and a valid index. `Cases::requires` adds a runtime
filter. Check `generation`, `probes`, `attempts`, `rejected`, `duplicates`
and `error` separately. Boundary probes do not count as model paths.

Keep `first_failure` and any `shrunk` record separately. Shrinking need
not find a minimum. A `cases::Failure` stores the model ID, input, seeds,
decisions, observed states and failure kind. Check `Cases::accepts` against
today's predicate and fixed list first. `replay_for` checks the expected
input and reproduces the violation without drawing a new seed.
Save limits separately. A raw `schedule::replay` or thread `replay_input`
checks only the runnable sets and choices. Compare the input, outcome
and states yourself. A matching interruption remains incomplete.

### Register simulations with Cargo

In a trusted package with a direct Verificable 0.8.0 dev-dependency, put
one unconditional, top-level `verificable::dst_test!` per scenario in
`tests/verificable_dst.rs`. Give each a unique simple name. Keep the
standard Cargo test harness. If automatic test discovery is off, declare
the `verificable_dst` test target explicitly. No `init` step is needed.
Ordinary `cargo test` runs the generated tests. Project-mode
`cargo verificable test` builds that target with `--frozen` and runs
only its registered scenarios alongside file checks. A file argument
limits the command to the file.

If Verificable detects `huacnlee/cargo`, it requires the active Rust
toolchain's official Cargo for this build only. The fork can ignore
`--target-dir`. Verificable rejects test binaries outside the run's
private target directory.

For a standalone example, start with an empty `src/lib.rs`. Copy
[`mutex.rs`](https://github.com/gosuda/verificable/blob/v0.8.0/examples/refund_schedule/mutex.rs)
from the checkout or unpacked crate to `tests/fixtures/withdraw.rs`.
Save the following as `tests/verificable_dst.rs`. The network may lose a
request but cannot charge it twice. Both threads ask for the same amount.
Check the number of approvals as well as the remaining balance.

```rust
use verificable::testing::{cases::Cases, network::*, threads};

struct Receiver {
    amount: u8,
    seen: bool,
    total: u16,
}

impl Protocol for Receiver {
    type Payload = u8;
    type Failure = &'static str;

    fn on_event(&mut self, event: Event<u8>, net: &mut Network<u8>) -> Result<(), Self::Failure> {
        match event {
            Event::Start => net.request(1, 2, 1, self.amount),
            Event::Message(m) => {
                if !self.seen {
                    self.total += u16::from(m.payload);
                }
                self.seen = true;
                if self.total != u16::from(self.amount) {
                    return Err("duplicate charge");
                }
            }
            Event::Timer { .. } => {}
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        true // This safety check permits lost requests.
    }
}

verificable::dst_test!(
    delivery,
    model,
    Cases::any::<u8>().seed(42),
    |&amount| Simulation::new(Receiver {
        amount,
        seen: false,
        total: 0
    }),
    |s| (s.now(), s.protocol.seen, s.protocol.total)
);

fn check(input: &threads::Input, path: &threads::Execution) -> Result<(), String> {
    let end = path.states.last().unwrap();
    let price = input.amounts[0];
    let paid = end.returns.iter().filter(|&&r| r == Some(true)).count() as u64;
    let expected = input.initial.checked_div(price).unwrap_or(2).min(2);
    if paid != expected || end.value != input.initial - expected * price {
        return Err("wrong approvals or balance".into());
    }
    Ok(())
}

verificable::dst_test!(
    withdraw,
    threads,
    Cases::any::<(u8, u8)>().seed(42),
    include_str!("fixtures/withdraw.rs"),
    |&(n, a)| threads::Input {
        initial: u64::from(n),
        amounts: vec![u64::from(a); 2]
    },
    check
);
```

```sh
cargo test
cargo test --test verificable_dst -- --nocapture
cargo verificable test --json
```

Here `cargo test` exits 0. The project command exits 6 with `verified=false`.
With seed 42 and 32 inputs, `delivery` runs 128 paths and `withdraw` runs 64.
Read `files[].targets[].dst` for the actual seed, inputs, paths, samples,
steps, failures and interruption. When `seed_scope` is `default`, the
summary seed can differ from the scenarios' seeds. Explicit `--seed`
and `--cases` override the seed and generated input count.

For a guided scenario, check `dst.generation`, `dst.attempts` and
`dst.probes`. A fresh run's method-level `attempts` includes the probes.
The raw `dst.attempts` counts draws separately. An incomplete search fails
the Cargo test and can give project exit 8. Even with `--prove`,
simulations remain tests.

On a duplicate charge or a wrong balance, compare the Cargo failure
with the project report (exit 7). When a token is available, use
`cargo verificable test --dst-replay TOKEN`. Do not add
a file, `--function`, `--seed`, `--cases` or `--prove`. A matching
failure repeats one path, reports the saved seed, sets `reproduced=true`
and still exits 7. Replay uses the recorded input without fresh probes.
For large integers, `dst.failure.input_encoding` can be `"json-text"`.
In that case, `dst.failure.input` holds the entire input as JSON text.
A changed token, rejected input, changed choices, observations or
failure must stop replay. Keep inputs small and losslessly serializable.
Tokens contain the inputs. Do not publish them or commit them.
Rerun the full suite after a fix.

For every registered engine, check `dst.failure` before replay.
A `dst1` or compressed `dst2` token is limited to 24,000 characters
and its decoded body to 1 MiB. If `replay_available` is false, report
`replay_unavailable` and the failure (7). `replay` is null. Keep the
original test, input and seed.

- `details_truncated=true` marks a trace, states or reason shortened to
  16 KiB for display. Replay still compares the full details.
- For JSON input or encoded choices over 512 KiB, report the
  affected field's `input_truncated` or `choices_truncated` flag,
  byte count (`*_bytes`) and digest (`*_digest`). The prefix is at most
  16 KiB. An input marked `input_encoding="json-prefix"` is incomplete.

### Register Tokio scenarios

Enable the `tokio` feature on the package's direct Verificable 0.8.0
dev-dependency for these additional `dst_test!` engines. Use the same
`tests/verificable_dst.rs` registration rules. The `tokio` and `sim` properties take an
owned input and return `()` or `Result<(), String>`. See the
[two replies example](https://github.com/gosuda/verificable/blob/v0.8.0/README.md#register-tokio-scenarios).

- With `tokio`, use `verificable::testing::dst::tokio` or the project's
  compatible Tokio 1.x dependency. Tokio time starts paused. Call
  `tokio::time::resume()` when needed for external I/O. Await tasks
  whose outcomes matter. Report `pbt`, `dst.replay_mode` of `input_only`,
  `dst.schedule_controlled=false` and zero controlled paths.
- With `sim`, call `verificable::testing::sim` operations explicitly.
  Recreate the state on each path. Keep wakeups inside the model.
  It controls task polls, aborts, virtual timers and the starting
  branch of `sim::select!`. Record application state with `sim::observe`.
  Await children before the root finishes. Blocking calls can defeat
  the step budget. Use a registered Tokio property for `tokio::sync::watch`,
  `tokio::sync::Barrier`, `#[cfg]` on `select!` branches (Tokio 1.55 or
  later) or external I/O.
  Report `dst`, `controlled_path`, `dst.schedule_controlled=true` and the
  paths, samples and interruptions.

- With `turmoil`, register a synchronous `|world, input|` closure. Call
  `world.host` and `world.client` with `testing::turmoil::hosts::net`
  sockets. Use `world.restart` to crash a server and rerun its factory.
  Ordinary `tokio::net` still uses the OS. Report `dst`, `input_only`,
  `schedule_controlled=false` and zero controlled paths. Never count
  these samples as exhaustive or reuse their success.
- For explicit packet choices under `sim`, use a fresh `turmoil::net::Net`
  with `turmoil::network::Network` on each path. Use that network's
  `net::shim::tokio::net` sockets. On Unix, scope simulated storage and
  ring operations to a separate `turmoil::disk::Disk` per host. Crash it
  explicitly after closing open files. See the
  [refund scenario](https://github.com/gosuda/verificable/blob/v0.8.0/examples/turmoil/refund.rs).

For framing and retry tests, run
`cargo run --locked --features tokio --example allocation`. Share the
controller, codec and expected outcomes across Tokio and `sim`. Use
`sim::stream::listen` for bounded byte streams. Offer short reads,
short writes, half-closes, reset, stall and resume at a few explicit
`Stream::choose` sites. Check queued bytes and the full commit history.
Use the [reference recordings](https://github.com/gosuda/verificable/tree/v0.8.0/benchmarks/allocation)
for exact simulation replay and input-only Tokio retries. Keep application
recordings private.

For each engine run `cargo test --test verificable_dst -- --show-output`
and `cargo verificable test --json`. With a token, run
`cargo verificable test --dst-replay TOKEN --json`.
A `sim` replay must match the input, decisions, events,
observations and failure. A mismatch is an input error (2). A `tokio` or `turmoil`
retry runs the input with its seed. Read `dst.replay_outcome`. Both `same_failure`
and `different_failure` exit 7. Only the former matches the failure kind
and message. Non-text panics share a single marker.
`passed` means `not_reproduced` and leaves the check incomplete (8).
Never infer a Tokio schedule from a seed or from the failure recurring.

### Keep regression inputs

Local Unix file checks retry private examples before reusing successful
results for eligible safe, synchronous PBT targets. Inspect `examples`
for stale inputs, changed failures and unsaved cases. A historical failure
can override a passing new sample. Check `failure_from_example` on a
multi-failure or measured search. Only fresh draws contribute to labels.
Use `targets[].example_replays` to identify observations contributed by
history alone. Save confirmed cases from either source by their position
in `failures`. Leave unstable and unconfirmed observations out.

The canonical path, concrete function and edition identify up to 16 recent
inputs per target. A run selects at most 128 and shares one timeout.
Keep tapes private. They can reveal values and replays repeat side effects.
Automatic history lives under `$XDG_CACHE_HOME/verificable/examples/v1`
or `~/.cache/verificable/examples/v1` when trusted. CI, nested checks and
Windows skip it by default. Use `--examples DIR` only with an absolute
private directory outside a checkout. Use `--no-examples` for a clean
sample. Both `--fresh` and `VERIFICABLE_INCREMENTAL=off` retain history.
Project tests, stdin, explicit replay, retained workspaces, `--coverage`,
`--check-calls` and `--no-cache` bypass it.

Inspect a complete failure from `cargo verificable test --json` before
saving it. Keep reports and cases private until you have checked their
arguments, tokens and messages. Use a separate directory for each target.
For `--max-failures`, select one confirmed entry with `corpus save --failure N`.
Use its one-based position in `targets[0].failures`. The default is the
first. Never promote an unstable or unconfirmed observation. Run the
saved case against the current source before relying on it.

```sh
cargo verificable corpus save --from failure.json --dir tests/fees --file src/lib.rs --function fee --edition 2021
cargo verificable corpus run --dir tests/fees --file src/lib.rs --function fee --edition 2021
```

Supply the exact path, function and edition for a safe single-call case.
For a registered `dst_test!` replace those flags with `--package shop
--scenario payment`. Models, threads and `sim` check decisions and observations.
Real Tokio retries the input. Report a pass (6), same or different failure
(7), or stale replay (8). Preserve passing cases. Run them before fresh
inputs with `testing::corpus::file(...).check(...)` or
`testing::corpus::scenario(...).check(...)`. Loading never approves a rewrite.
If the same input and choice ranks produce different observations or
decisions, preserve the original case and report the conflict (2).

### Check concurrent responses

Use `verificable::testing::history::History` for a small complete
history. Record each invocation and response using one operation ID.
Order events at the boundary where clients observe them. Check the
responses and final state against an independent sequential rule.
Use `History::simulated()` inside a controlled simulation to record
events for replay.

Call `check(initial, observed, budget, model)` with an isolated state
clone and a deterministic transition that predicts each response.
Preserve the order of non-overlapping calls. Report `Witness` with the
legal order or `Violation` with the conflict after exhaustive search.
Treat `Empty`, `Pending`, `Invalid`, `Exhausted` and `ModelError` as
inconclusive. The budget counts model calls and cannot stop a callback
that fails to return.

From the checkout or unpacked crate, run
`cargo run --locked --features tokio --example refund_history`.
Compare 10 paths with witnesses against six failing split updates out
of ten. With proof tools, run
`cargo verificable --strict cases/refund_history.rs`.
The theorem covers the sequential refund function. State the simulation
inputs and scheduling bounds separately.

### Check overlapping transactions

Run `cargo run --locked --features tokio --example transactions`.
Create a fresh `testing::transaction::Store` for each `sim` path.
Check the payout cap separately from `check_snapshot()` and
`check_serializable(budget)`. The latter respects real-time order
and treats each transaction as one operation. Use `commit_with` to
explore a disconnect before commit and a lost response after commit.
Check the retry with and without a request ID stored in the same transaction.

Use `History::unknown(id)` for an explicit unknown outcome. Show the
witness choices from `resolutions`. Keep missing outcomes pending.
Wrap custom database errors with a `fault::Plan` injector and check
`finish()` and the final state. Describe the SQLite comparison on
macOS as an input-only retry on real Tokio.

### Inspect a timeline offline

For a registered scenario named `refund`, save `cargo verificable test
--json` output outside the project with the test exit code. Run
`cargo verificable timeline ../results.json` or
`cargo verificable timeline --scenario refund --format html ../results.json`
and redirect the HTML to a private file. Use `PACKAGE::NAME` if needed.
The 16 MiB input limit applies to both files and stdin.

Exit 0 means rendered. The viewer performs no replay. Point out clipped
or missing events. Keep totals distinct from the first failing path.
Tokio input retries have no recorded schedule. For a successful retry,
pass a JSON array from `serde_json::to_writer(file, injector.trace())`
to the viewer and report the enclosing test result separately. Keep
the raw report private and review scenario names before sharing.

### Shrink a failing sequence

Keep the original failure and its recording. For deterministic stateful
tests, give each operation a stable `Step` ID. Use `Step::requires` for
dependencies such as retrying a previously issued refund. Keep the
business request ID separate from the step ID.

Call `verificable::testing::scenario::minimize` with the steps, expected
failure kind, attempt budget, fresh state constructor, evaluator and
strict replay callback. Build fresh state on every run and check the
full recorded observations. Bound the callbacks themselves. Report
`original_len`, `reduced_len()`, `attempts`, `replays` and `stop`.
Keep the last replayed failure on incomplete work or replay drift.
`LocalMinimum` only rules out another single deletion with dependents.

From the source checkout or unpacked crate, run
`cargo run --locked --example minimal_scenario`. The store example
reduces ten operations to four and replays the wrong read after
a delete and a second write.

### Run the packaged simulations

`cargo install` provides the CLI. Run these examples from a Verificable
0.8.0 Git checkout or an unpacked source crate. The network example needs
Rust. The Lean and combined examples also need Lean 4.36.0 and Lake.
Choose a new file for each recording. Only the Git checkout includes
the double-refund GIF and asciicast.

```sh
cargo run --locked --example network
cargo run --locked --features tokio --example tokio_refund
cargo run --locked --example lean_schedule -- record first.json
cargo run --locked --example lean_schedule -- replay first.json
cargo run --locked --quiet --example refund_schedule -- record refunds.json
cargo run --locked --quiet --example refund_schedule -- replay refunds.json
```

The Tokio example races a receipt against a timeout. Without duplicate
protection a retry pays 200 cents instead of 100. It checks this expected
failure with library replay and retries the same input on real Tokio
with duplicate protection. It exits 0 when those checks pass.

The combined example checks the saved limits too. Replay covers only
the saved paths. Expect the split update to approve ₩14,000 against
₩10,000 and the reduced failure to approve ₩2 against ₩1. A separate
CAS retry correctly approves ₩7,000 and ₩3,000, leaving ₩0. The virtual
network charges each ID once despite a lost reply. Reject a changed
record or outcome. These checks do not cover OS scheduling, weak memory,
real sockets or progress.

With GNU `timeout`, run `bash examples/lean_schedule/check.sh` to check
the two-buyer model's proofs and compare model steps with Rust. Report
these proofs separately from tests of the Rust implementation.

## Check the Cargo build you ship

Use `cargo verificable inventory --trusted --package shop --lib --features refunds --json`
only in a trusted locked workspace. The offline Cargo build runs dependencies,
build scripts and procedural macros with your permissions. Use `--bin NAME`
instead of `--lib` for a binary. Check excluded and unresolved items against
the expected target, features, profile and Rust edition. Repeat for every
configuration you need. Report generated items that prevented full discovery.
Compare `fingerprints.source_sha256` for parsed sources and
`fingerprints.build_sha256` for the observed settings. A missing fingerprint
leaves the comparison incomplete. These identifiers cannot certify a binary
or replace a new proof after a body change.

Have the owner review the `review` object. Keep the approved nonempty set
of targets and their header hashes outside the proposed changes. Repeat
the command with `--prove --required ../required.json`. Preserve failures
for removed or altered declarations. An inventory alone establishes no proof.
If a batch leaves open goals, inspect the per-function retries. Each caller
needs its full set of helper proofs. Count each proved inventory row once.
The proof rechecks the standalone source. List its assumptions separately
from what Cargo built. Never upgrade partial or missing evidence to success.

## Register checks in a repository

When asked to set up testing, inspect the package manifest and existing
tests. From the package root, add a direct dev-dependency only if missing.
If a normal build compiles `#[hax_lib::…]` attributes, add the regular
dependency with `cargo add 'hax-lib@=0.5.1'`. Skip it for unannotated Rust
or standalone files read only as text.

Rust 2021 proofs require CLI and library version 0.4.0 or later.
New Rust 2021 registrations read the package edition at runtime. Older
proof tests use Rust 2024. For a 2021 package, compare a fresh registration
with the previous one using the reviewed migration procedure below.
Preserve pinned contracts, scope and any user edits.

Existing proof tests from `init` require the 0.1.2 library or later.
Existing property tests from `init --test` require 0.2.0 or later.
Cargo runs the resolved library. Source correspondence, concrete
instances and Tokio properties need version 0.3.1 or later. Confirm
the CLI and resolved library with `cargo verificable --version` and
`cargo tree --locked -i verificable`. When authorized, update an older
pin in its existing dependency section and run
`cargo update -p verificable --precise 0.8.0` if needed. Keep proof
registrations from 0.1.2 and property-based tests from 0.2.0. Both pin
contract headers. Older generated tests still compile. Version 0.1.0
checks the original file and 0.1.1 also pins
scope. Both need a one-time, reviewed re-registration to pin headers.

Register one supported file once. Use bare `init` for `src/lib.rs`.

```sh
cargo add --dev 'verificable@=0.8.0'
cargo verificable init packet.rs
cargo test --test verificable -- --list
cargo test
cargo test --test verificable -- --nocapture
```

Alternatively run `cargo verificable init --function Reading::get src/lib.rs`
for an explicit selection. Preserve existing tests. Check the registered
path, names and modes, `#[test]` in `tests/verificable.rs` and exactly one
`verify_source: test` in the list. For `autotests = false` init adds a
missing `[[test]]` entry. Installing the CLI alone never registers a test.

Deleting every contract can switch a standalone check to panic freedom.
Registered contract tests reject this, new assumptions on unconditional
targets and a drop from full to partial coverage. Review any change in the
target list, even if coverage grows. Standalone inputs are read as text.
Existing unit tests run only in compiled Cargo targets.

On a contract warning, report the file, function and changed `requires` or
`ensures`. Even whitespace in a recorded header matters. Preview with
`cargo verificable update-reduced` from the package root. Compare the
change against independent expectations. Fix unintended edits. Use
`cargo verificable update-reduced --apply` only with explicit approval of
the reviewed changes. Never refresh a registration just to pass tests.
Applying saves the previous test as `tests/verificable.rs.*.bak` and replaces
only the generated test. Keep the backup private. Neither command proves
anything. Inspect the diff and rerun the full `cargo test` suite.

The command refuses older or modified templates, lost targets and new
production exclusions. Preserve hand-written tests and custom `[[test]]` paths.
For an approved migration, back up only an unmodified legacy generated test
outside the package. Rerun `init` with the same arguments, diff against the
backup, confirm one listed test and rerun the suite.

For a repository review, strengthen contracts on supported functions only
where the evidence warrants it. Preserve existing assertions. Never change
the expected behavior just to clear a failure.

## Generalize an ordinary Rust test

Start with `cargo verificable generalize` or `cargo verificable generalize --all-tests`.
Both preview unit and integration tests in the same packages as
`cargo verificable test` without a file.
`cargo verificable generalize --test refund` previews the integration target
named `refund`. Review each proposed relation, suggestion and exclusion.
A scalar example needs an explicit relation or an independent
`hax_lib` postcondition. `assert_eq!(refund(7, 9), 7)` alone yields a
suggestion. It cannot tell you what other inputs should return.
Look for explicit bounds joined by `&&`, a comparison after swapping
same-type inputs, or a scalar round trip. A synchronous `Result<(), E>`
test needs a final unambiguous `Ok(())` and no early return or `?`.
For mixed `Ok` and `Err` examples, get an independent rule for success
and the expected error.

For a large project, use `cargo verificable generalize --json`. Read
`targets[].tests` for locations, proposals and reasons. Keep module
`exclusions` separate. A `summary.actions.convert` count describes the
plan. Check `summary.applied`, `summary.validated_tests`, `changed_files`
and `rerun` on the edit command with `--json` before reporting additions.
Report failures with the exit code and diagnostics from stderr. The
same source location is counted once per target, even when opposite
feature gates both name that module.

For each `convert` or `merge` row, compare the source and
`targets[].tests[].proposal_sha256` before applying a reviewed plan.
The digest covers the proposed test body after the marker with CRLF
normalized to LF. A preview describes the sibling added by `--write`.
The `--replace` report covers the combined body instead. Review changes
even when the abbreviated proposal stayed the same.

A literal byte table can supply a round trip such as
`assert_eq!(decode(&encode(input)), Ok(input.to_vec()))`. For supported
local codecs the generated test varies one byte at a time over 0 through
255, keeping the other bytes and length fixed. Count attempts separately
from distinct inputs. Tables need 1 through 256 byte positions in total.
Do not infer a rule from a list of fixed successful and failing cases.

`hold` and `suggest` leave the example unverified. Item macros, custom
derives and `cfg_attr` can introduce names. A built-in derive such as
`Debug` can also require review if its name might be shadowed.
Check for files shared with other workspace targets, even outside the
selection. An unresolved item-level `include!` path can hold tests in
other packages. A known filename narrows the hold to matching files.
The scan follows visible `macro_rules!` calls that emit `include!` and
simple forwarded arguments. Check procedural macros, external re-exports
and computed names yourself. Isolate shared tests before either edit.
Edits that would change production exclusions recorded by `init` are
also held. Review `--write` and `--replace` separately.
Check which function each import or alias selects. Exit 0 with
`No changes needed.` gives no evidence that a property ran.

For example, suppose `capped` in `tests/refund.rs` calls
`refund(paid, requested)` with `paid = 10u8` and `requested = 12u8`.
Keep both `assert_eq!(amount, 10)` and `assert!(amount <= paid)`.
Use the cap as a property only if it also applies to other inputs.
When asked to edit a trusted project, choose one command. Both run
Cargo and can change multiple files.

- `cargo verificable generalize --all-tests --write` keeps `capped` and adds
  `verificable_generalized_capped` beside it. Run both with
  `cargo test --test refund`.
- `cargo verificable generalize --all-tests --replace` keeps the name
  `capped` and runs the original assertions first. Rerun with
  `cargo test --test refund -- --exact capped`.

After `--write`, `--replace` can report `action=merge`. Confirm that the
original test now runs the fixed assertions and the generated cases.
New tests avoid integer `as` casts. An exact 0.3.1 sibling stays as-is
on `--write`. Review `--replace` to migrate it. When a new combined
test's body changes, the saved digest flags a conflict. Preserve the
edit and review both parts. Older combined tests have no digest.
Both modes check the changed tests offline in a temporary copy before
installing edits. Inspect the diff and run the full suite. An implementation
that always returns zero satisfies the cap but fails the fixed assertion.
Returning one when `paid == 0` fails on `seed=0 input=(0, 0)`. This example
checks small input pairs, boundary values and cases generated with seed 0.
Report the tested inputs separately from proofs.

### Example prompts

```text
$verificable generalize my Rust tests. From the workspace root, run
cargo verificable generalize --json to preview unit and integration tests
in Cargo's default members. Do not edit files or run tests. Show each
candidate's location, proposed rule and proposal_sha256. For suggest or hold,
group the reasons and explain how to address each one without weakening
any assertions. List excluded modules separately.
```

Send this follow-up only after reviewing **all** the proposed additions.

```text
$verificable generalize the tests in this trusted workspace. I approve
all the candidates we reviewed. Repeat the JSON preview and compare the
source, candidates and proposal_sha256 values with what we reviewed.
Stop if anything changed. Run cargo verificable generalize --all-tests --write
to add property tests only for those candidates. Check the diff to confirm
every original test is intact. Run cargo test -- --show-output and report
the names and results of the original and generated tests that ran.
If no property tests ran, say so even on exit 0. Repeat the write command
and confirm it makes no further changes.
```

## Mutation testing

Use `cargo verificable mutate` from a trusted Cargo root. The mutation step of
`check` uses the same backend. Install it with `cargo install cargo-mutants --version '=27.1.0' --locked`.
Preview with `cargo verificable mutate --list --file src/lib.rs --json`.
Check excluded candidates before running. Copies protect the working
files, but Cargo, build scripts and tests execute with local permissions.
Detached processes can outlive a timeout. On Windows this can include
a descendant whose parent already exited.
Cache dependencies first. Runs are offline and use the lockfile if present.
When using the huacnlee fork, keep the selected toolchain's official
Cargo installed for disposable builds. A custom `CARGO` wrapper selects
its own backend. Direct it to the toolchain's Cargo to keep output in
the copy and test binary names stable.

A failed Cargo build in `mutate` or `fault --run` is a tool error (3).
Read `cause` in JSON. For `disk_full` check free space, for
`offline_dependency` prefetch dependencies, for `lockfile` check the
locked graph, and for `unknown` inspect the bounded text diagnostic.
Never count a build failure as a caught edit or injected test failure.

1. Select implementations with `--file`, `--package` or `--workspace`.
   Use `--in-diff FILE` for changed implementation lines. Keep standard
   `a/` and `b/` prefixes. An empty selection has no score. A test-only diff
   needs an explicit implementation selection. Limit work with `--limit N`
   and `--timeout SECONDS` per command. Rerun one ID with `--id ID`.
2. Save `cargo verificable mutate --json` outside the project. Include
   registered PBT and DST through Cargo. `--lib` omits integration tests.
   `--test NAME` runs one integration target. Check that the same original
   tests pass twice. Only repeatable failures count as caught.
3. Keep contracts and implementation fixed. Review survivors against the
   requirements. After adding approved tests, repeat with the same Cargo
   scope and `--compare BEFORE.json`. Report `comparison.newly_caught`,
   `no_longer_caught` and unmatched counts. Added or moved tests need
   not change the edit ID. Do not compare scores from different selections.
4. Report `caught` and `missed` separately from `unviable`, `unstable`,
   `timeout`, `error`, `not_run` and skipped sites. Only caught and missed
   enter the score. Check the exit code. A listing or completed detection
   gives 0, a survivor 7, an empty or incomplete run 8, invalid input 2,
   a tool error 3 and a timeout 124. A PR sample of up to five changed
   library mutations is advisory. A score cannot establish a proof.

With `mutate --pbt --lean`, read each observer's baseline and changed
result separately. Check that both use the package edition. A library
or binary with a conflicting edition leaves these checks unsupported.
A reproduced PBT counterexample does not change the
Cargo score. A Lean failure with open goals is `unproven`. To test one
function independently even if Lean supports it, use
`cargo verificable test --pbt --function NAME FILE.rs`. This opt-in
experiment cannot satisfy a proof. It excludes `--prove` and project mode.

For a missed mutation try `cargo verificable mutate --lib --suggest --json`.
Inspect `suggestion.basis` and the input before proposing the test. A
`confirmed` suggestion passed twice on the original and failed twice on
the same mutation. It uses an existing independent relation or supported
postcondition. Explain `unavailable` or `incomplete` results. The candidate
still counts as missed. Never derive the expected value by running or
copying the implementation. Review the rule before adding the test and
compare the same mutation IDs afterwards.

## Fault injection

Use a local test double. Carry `verificable::testing::fault::Plan` in
`Cases` and start a new injector on every path. A point counts attempts
from one. `Action::Fail` fails before a call. `Action::PartialWrite(n)`
writes a nonempty strict prefix through `write`. For a lost reply use
`Plan::new().on("refund.save", 1, Action::LoseResponse)`. Wrap the actual
save in `call` or `call_async`. Check `Error::ResponseLost` separately from
`Error::Operation`. Retry the same ID and assert the stored state and the
total paid. Inspect `trace()` and require `finish()` to catch unused rules
and unfinished attempts.

To try existing Cargo tests without editing them, preview
`cargo verificable fault --list --file src/lib.rs --json`. Check the
supported operations, held signatures and resources used by the project.
Only in a trusted locked workspace with cached dependencies and disposable
fixtures, run `cargo verificable fault --run --file src/lib.rs --limit 5 --json`.
Build scripts and external effects can repeat. Observations count calls
across the selected serial tests and exclude Cargo build scripts. Narrow
the target if several tests could account for a call with a missing or
ambiguous label. The tool checks each fault twice in
separate copies. Use `--id ID --nth N --action fail`, `lose-response` or
`partial-write` with the same scope and `--run`. Only a supported byte
writer can take a short prefix. Keep a natural error distinct from injection.
Report failed assertions (7), tested cases (6), incomplete or unobserved
calls (8), timeouts (124) and tool errors separately. Review incomplete
counts even on exit 7. Use explicit plans for controlled path replay.

Use `cargo verificable fault --run --workspace --timeout 3600 --json`
for all supported actions on successful calls. The sample default caps
sites and attempts at five each. `--workspace` and `--resume FILE`
remove both caps unless you set `--limit N`. Use `--package NAME` in
place of `--workspace` to select one member's definitions and tests.
Save JSON outside the workspace. Continue a limited run with
`cargo verificable fault --run --resume FILE --timeout 3600 --json`
and repeat the original selectors, including any diff. Keep the same
root, sources, lockfile, tests and private cache. Inspect `remaining`,
`unobserved`, `summary.skipped_by_reason`, `resume.restored_attempts`
and `timing.attempt_ms`. Use `--fresh` to repeat previous attempts.
For an ambiguous caller, narrow the test scope. The runner uses Cargo's
test binaries to distinguish repeated names across suites. Count natural
errors toward the journal limit of 16,384 calls per site per test run.
Narrow the selection if the report exceeds 16 MiB.
Preserve confirmed failures (7) even if the run also timed out.

For PR automation, preview `cargo verificable init --automation --json`
in the Git and Cargo root. With approval, add `--write` and inspect
`.github/workflows/verificable-checks.yml`. Preserve other workflows and
registrations. The two advisory jobs check changed Rust lines under
`src/` against existing tests with a committed lockfile, read-only access
and public dependencies. Keep secrets and shared writable caches separate.

Use `cargo verificable check --json` at a trusted workspace root to
run all five methods. Use `--in-diff changes.diff --limit 5 --timeout 900`
for a bounded PR run. The default budget is 2,700 seconds. The diff
keeps full workspace tests and scenarios. Source checks can follow
same-file callers. Use a full run for deleted or cross-file dependencies.
Install cargo-mutants 27.1.0 for edits. Run check outside Cargo tests.
The initial Cargo suite has to pass, including registered proofs.
After that, missing proof tools and open goals allow other checks to run.
Report `cargo` and each of the five `methods` in `verificable.check.v1`
separately with counts, elapsed time, omissions and evidence. A failed
test or missed edit (7) takes priority over a timeout. A tested result
(6) is finite. Never call the whole workspace verified. Preview
`cargo verificable init --automation --check` for one advisory job with
the same PR limits. It does not install the proof tools.

Run `cargo run --locked --features tokio --example fault_refund` from a
checkout. Verify 100 cents once per ID and 200 for the broken store.
Use `plan.injector()` with real Tokio. Only the input and plan repeat.
Use `plan.sim_injector()` in a controlled task to record fault events
and `sim::observe` for application state. For registered cases use the
printed `--dst-replay` command. Claim exact replay only for controlled
decisions and observations.

### Example prompts

```text
$verificable Preview cargo verificable init --automation --json in this
trusted repository. Show me the proposed workflow, its permissions, how
it picks changed lines and which tests might touch external services.
Wait for my approval before writing it. Report missed mutations and
unreached fault sites separately. Keep my existing registrations intact.
```

```text
$verificable Find gaps in the tests for src/lib.rs in this trusted project.
Run cargo verificable mutate --list --file src/lib.rs --json first. If the
pinned tool is missing, tell me how to install it. Run up to five mutations
with --limit 5 --json. Save the report outside the project. For each
survivor, propose an input and an expected result from the requirements.
Keep source and contracts intact. After I add tests, rerun with --compare
and report only the matching IDs that changed outcome.
```

```text
$verificable Check refund retries in a local test store. Use a fault Plan
with Action::LoseResponse on the first refund.save call. Retry the same
request ID, check the receipt and total paid, and require finish() to
succeed. Compare the correct implementation with a test double that pays
twice. Use the same cases in Tokio and sim. Report the Tokio input retry
separately from exact sim replay with --dst-replay.
```

### Check crash recovery

From the checkout or unpacked crate, run
`cargo run --locked --features tokio --example refund_recovery`.
Use `verificable::testing::storage::Log` to model a single writer.
Check the count returned by `append` before committing. A successful
`sync` commits the full pending suffix atomically. Injected failure
before sync leaves it pending. Losing the response after sync still
commits the bytes. Pass `log.crash()` to `Log::restart` and retain the
same injector across restarts within one path.

Compare the payout and receipt saved together with a crash between the
two syncs. Check cumulative payouts by request ID against the original
requests. The example replays a duplicate payment in five decisions.
Limit claims to this memory model. It excludes write reordering, torn
sectors and external service transactions.

To explore surviving prefixes, run the `storage_crash` and
`storage_crash_paths` examples with the same flags. Use
`Log::crash_with(Crash::Blocks(size)).await` in `sim`. Each pending
write can keep a different number of blocks. Compare the bytes and
payout count after replay. Use `Crash::LoseAll` to lose every pending
write. See the [path counts](https://github.com/gosuda/verificable/blob/v0.8.0/benchmarks/storage/paths.csv)
and keep sampled runs distinct from complete searches.

With `storage::Disk`, sync file data and directory names separately.
Start each boot with `sim::restart::Node::restart`. Spawn volatile tasks
through `Process::spawn` and peers with `sim::spawn`. A crash discards
unread requests. Test peer retries with a new mailbox and a recovered
disk. Keep recordings private because they contain the surviving bytes.

## Compare a proposed change

Get `OLD.rs` from a protected, independently reviewed revision. Record its
commit SHA. Keep the baseline and independent examples outside the proposal,
especially when code, contract and registration change together. Run
`cargo verificable compare --baseline OLD.rs --json NEW.rs` first. It needs
no proof tools. Exit 0 can still miss a bug in the function body.

Report changes to signatures, caller obligations, results, preserved or
updated state, targets and scope. Treat unknown implications as unresolved.
Use `--recheck` to try the earlier contracts on the new bodies. For Rust
2021, use `--recheck --edition 2021` and check `recheck.edition` in JSON.
The default is 2024. Add
`--function NAME` for one target and report that limit. Check
`recheck.status`, `recheck.theorems[].correspondence` and
`recheck.replayed` for the baseline declarations with current bodies. Treat
`unavailable` as unproved. Verify the proposed contracts separately.
Preserve `review_required` even on a proof failure. Exit 5 requires
independent review even after a successful recheck. Local approval and
`update-reduced --apply` cannot approve a CI change.

When asked whether the same inputs still produce the same outputs,
run `cargo verificable compare --baseline OLD.rs --behavior --json NEW.rs`
on trusted files. Review `changes` separately. Both preconditions must
admit an input. Check `behavior.targets[].inputs`, `filtered`, `status`,
`reason` and `witness`. Check `requires_difference` for an input that only
one side accepted, even if the contract text stayed the same. Use
`--function NAME --replay TOKEN` separately for a change in acceptance
and a difference in return, panic or `&mut` state. Review stable differences
(5) against the intent. Identify unstable or skipped cases separately.
Only claim agreement on the tested inputs (6). The comparison runs fresh,
does not check `ensures` and cannot replace a separate `--recheck`.

## Reuse a verified result

On Verificable 0.6.0 or newer, leave incremental checks on for trusted,
deterministic work. A second `cargo verificable --json packet.rs` can
reuse matching evidence. If the user asks for a new proof, run
`cargo verificable --fresh --json packet.rs` and check `replayed_now`.
Use `VERIFICABLE_INCREMENTAL=fresh cargo test --test verificable -- --show-output`
for a registered proof. Preserve the exact registration and check its pins.
Repeat an observed failure with `--replay` or `--dst-replay`. A replay always
runs the relevant check again. Real Tokio can repeat the input only.

- Read `incremental.executed`, `reused`, `bypassed` and `stored` for this run.
  Check `units` and `truncated`. For Lean, report `replayed_now` and
  `reused_theorems` separately. Older registrations print a historical
  theorem total. Read the library's incremental log before claiming a new
  replay. `--inspect`, `--check-calls` and `--keep` require new work.
- A changed helper or contract can invalidate its callers. Freshly check
  the inventory, required targets and selection even if a proof was reused.
  Direct PBT also depends on sample hints, options and seed. Only registered
  `model`, `threads` and `sim` scenarios with known seeds can reuse DST runs.
- With mutations, distinguish a reused `caught` edit from fresh detection.
  Use `--compare` for the before/after decision. With faults, a success
  requires a complete campaign with repeatable observations and injections.
  Preserve failures and incomplete reports for diagnosis.
- Keep `VERIFICABLE_INCREMENTAL_DIR` absolute, private and outside the tree.
  Include tests, fixtures, local dependencies and the lockfile in the review.
  Registered DST can reuse identical checkouts on different CI runners.
  Direct reads of Cargo manifest paths tie the corresponding tree to its
  location. Use `--fresh` for path-dependent macros or generated code.
  Change `VERIFICABLE_CACHE_EPOCH` when external inputs change. For unstable
  or untracked inputs set `VERIFICABLE_INCREMENTAL=off`. Use `--no-cache` to
  skip shared proof dependencies too.
- For a trusted POSIX Actions job, pin both invocations of
  `gosuda/verificable/.github/actions/incremental` to one reviewed commit.
  Restore before checks, save after success and choose separate scopes for
  matrix configurations. Trust every writer. Imported records still need
  matching keys. Keep advisory PR results separate from trusted pushes and
  independent review. `init --automation` previews the advisory workflow
  for mutation and fault checks. Inspect the generated changes before writing.

## Test how much a contract permits

For a closed scalar function with a contract, run
`cargo verificable challenge --function NAME --examples rules.json --json FILE.rs`.
Choose allowed inputs, exact results, forbidden answers and rejected
inputs independently. See the [refund examples](https://github.com/gosuda/verificable/tree/v0.8.0/demo/challenge).
Check `original.examples` before `mutations[].differences`. Exit 5 calls
for review. Explain each surviving edit. Exit 8 includes missing examples
and incomplete analysis. Exit 0 covers only the bounded alternatives and
examples. Keep this evidence separate from proofs and code mutation scores.

## Interpret and report

Use `cargo verificable evidence REPORT.json` to turn one saved file proof,
test, check, inventory, mutation or fault result into
`verificable.evidence.v1`. Exit 0 confirms conversion only. Check
`report.exit_code`, every scope, gaps and each method separately. Use the
[independent reader](https://github.com/gosuda/verificable/tree/v0.8.0/examples/evidence)
to compare fully identified targets. Keep original reports private and
review metadata before sharing. Only use `--include-private` when the
recipient can receive inputs, traces and replay tokens.

Report each rule and its source separately from what the contract permits,
what the code did and what Lean proved. Distinguish confirmed counterexamples
from untested hypotheses. Include uncertainties, exclusions and blockers.
Give the path, command, status, mode, theorem names, goal counts, axioms
and replay result. The following codes apply to direct file checks. Scan, doctor,
registration, version, help and skill export never verify code. Cargo reports failures
through its own test harness.

- **0** requires one `subject.<name>.spec.proof` per expected target
  with the matching `replayed` count. In text output, `goals=0` with
  `closed_by=hax_mvcgen` means normalization closed an audited proof.
  `vrml=unused` means no residual goals remained across the selection.
  Otherwise check one successful `vrml` step per residual goal.
  Vermilion can prioritize
  `nlinarith` for product comparisons and combine simplification with
  `grind` or `nlinarith`. Report the tactics recorded in `rungs`.
  Missing evidence is inconclusive.
  The example has four goals for `increment`, three for `valid_length` and
  `replayed 2 theorem(s)`. Only `propext`, `Classical.choice` and `Quot.sound`
  are allowed. Report [source correspondence](#check-source-correspondence)
  separately from panic freedom and contract guarantees under the
  preconditions. State which inputs the contract excludes.
- **1** means Vermilion left a goal open. A failed search alone proves no
  counterexample. Reproduce any claimed witness independently in Rust.
  For example, changing only `length < 4097` to `length < 4096` in a scratch
  copy rejects 4096, which the unchanged contract accepts.
- **2** means usage or input rejection. **3** means a tool, workspace or
  evidence failure. **4** means the proof covers only a subset. Report
  exclusions and avoid claiming whole-file success. **5** is specific to
  comparisons that need independent review. **6**, **7** and **8** come from
  [tests](#test-code-that-lean-cannot-check). **124** means timeout.
  Every other failure is inconclusive.

For diagnostics, use `cargo verificable --verbose --keep NEW_DIR packet.rs`
with a fresh path under an existing private directory. Input rejection can
precede directory creation. For initial tool failures, check `NEW_DIR/hax.log`
and the CLI error. Inspect `selection.json`, `src/lib.rs` and `extract.log`
as available. Compare `proofs/lean/Correspondence.lean` with the original
file and `Funs.lean` and `Specs.lean` in `proofs/lean/Subject/Extraction/`.
Check `correspondence.log` for `VERIFICABLE RELATED`, `prove.log` for goals
and `audit.log` for `CHECKED`, `SPEC` and `CORRESPONDENCE`. Verify all three
kernel replays in `correspondence-replay.log` (`Correspondence`),
`spec-replay.log` (`Check`) and `replay.log` (`VerificableProof`).
Keep logs private. If ancestor Cargo or toolchain settings block extraction,
use a clean `TMPDIR` or a fresh `--keep` path outside the project.
If exit 3 names a directory that other users can change, choose a path
whose parents only the user can write to.
Never change permissions to get past this check without the user's approval.
Commands receive only [listed variables](https://github.com/gosuda/verificable#what-a-run-takes-from-your-setup)
and none of the user's Cargo settings. A failed command names the variables it
did not receive. A private `TMPDIR` outside the project avoids its parent
settings. For a blocked fetch or registered simulation, use a separate
`CARGO_HOME` with the required archives. Missing Tokio or Shuttle methods
can give an incomplete result (exit 8). If exit 3 names a crate archive or an
extraction tool that differs from the official one, report it. With approval,
delete exactly what the message names and rerun.
The Lake dependency cache is separate from incremental results. On a
miss, check the new extraction, source model and proofs. Damaged tactic objects trigger
a private rebuild that leaves the cache intact.
In this repository, Verify and Platforms can also restore common hax and
Aeneas outputs from a passing main build. Compare the actual Lake rebuilds
and total times. A restored file count alone cannot establish a speedup.
Skip cross-run reuse for published-crate checks. Keep subjects, replay
records and audit results out of dependency caches.
For cache errors retry with a new absolute `XDG_CACHE_HOME` or `--no-cache`.
After an interruption, leave the lock file in place and check that earlier
builds have stopped. Use `--timeout SECONDS`
to change the default 2700-second budget when appropriate. After an
authorized fix, rerun the same contracts and report the new evidence.
