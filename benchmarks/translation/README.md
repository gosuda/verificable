# When two Lean translations agree on the wrong program

At `x = 0`, [the original increment](../../cases/packet.rs) returns 1.
Change the extracted increment to `x + 0` and its postcondition to
`r >= x && r == x + 0`. The edited body returns 0 and the edited predicate
accepts it. Verificable 0.7.0's generated correspondence proofs reject
both changes. Make the same edits in the generated `Verificable.Source`
definitions and **all three Lean modules replay successfully**.

This experiment deliberately changes generated Lean in disposable copies
after the CLI has finished. The original CLI run verifies the original
Rust. The verdicts on edited copies come from Lean directly. They give no
evidence of a hax defect or of the CLI accepting a modified workspace.

## Reproduce

From this checkout, use Python 3.9+, official Cargo and rustc 1.100.1,
nightly-2026-11-25 with the hax components, the pinned cargo-hax 0.5.1
archive (`c11a456`), Lean 4.36.0 and a prepared dependency cache. Use a
trusted installation and a private parent directory accepted by `--keep`.
Set `PRIVATE` to that directory outside any ancestor Cargo overrides.
Set `CLI070` and `CLI080` to the respective `cargo-verificable` executables.
The script can also use the executable on `PATH` if you omit `--cli`.

```sh
export PATH="$(dirname "$(rustup which --toolchain 1.100.1 rustc)"):$PATH"
export ELAN_TOOLCHAIN=leanprover/lean4:v4.36.0
export CARGO_BUILD_JOBS=2 LEAN_NUM_THREADS=2
python3 -IB benchmarks/translation/run.py --baseline --cli "$CLI070" "$PRIVATE"
python3 -IB benchmarks/translation/run.py --semantics --cli "$CLI080" "$PRIVATE"
```

Run each command independently. Each starts with a fresh
`--json --fresh --keep` proof, with `VERIFICABLE_INCREMENTAL=off`. The
script checks the source digest and bytes, both targets, pinned tools,
Lean manifest, fresh extraction builds, audits and three kernel replay
logs before copying the Lean tree. It installs and patches no tools.
Only the CLI performs a Lake build. Copies use the CLI's dependency links
for imports and recompile `Funs`, `Specs` and `Subject.Extraction` directly.
Each copy starts without the objects or executable IR for those modules
or the three proof modules. The script removes its private directories
on exit. No proof results or generated workspaces are needed from a
previous run.

## Measured baseline

With [Verificable 0.7.0](https://github.com/gosuda/verificable/tree/8414ca2ea395cace5d743ab0e47403aaabc15258),
all seven extraction-only trials failed at the expected equalities.
**All seven synchronized trials passed**, including the three that change
both a body and a postcondition. The independent AST mode below is a
separate regression check.

On macOS arm64 with two Lean threads and warm dependencies, one full run
took 515.5 seconds. The fresh CLI proof took 160.0 seconds, the unedited
copy took 42.3 seconds and each pair took 40.8 to 47.9 seconds. The total
also includes compiling and running the Rust observer and cleanup. These
are elapsed times on a shared machine, including any wait for the cache
lock. The serial run needs one extraction, eight private Lean builds of
the packet modules and 27 individual kernel replays including the CLI.
Tool installation and cold dependency builds are outside this measurement.

## What changes

The extraction-only check keeps the entire source model fixed. Since
0.3.1 this comparison already covers simultaneous changes to extracted
code and contracts. See [the earlier regression suite](../../ci/translation.py)
for the comparison with 0.3.0. Here each trial requires a mismatch for
**every** edited definition and success for all other source equalities.
The synchronized check keeps exactly that edited extraction and also
changes the corresponding right-hand sides in `Verificable.Source`.
The Rust file, hax input, proof scripts, theorem statements, audits,
`.spec` assembly and any independent AST stay fixed.

| Trial | Change in each translation | First difference from Rust | Changed observations |
| --- | --- | --- | ---: |
| `add-zero` | Add 0 | `increment(0)` returns 1 → 0 | 256 |
| | Require `r >= x && r == x + 0` | `post(0, 0)` false → true | 511 |
| `lower-bound` | Test `length > 1` in the guard | `valid_length(1)` true → false | 1 |
| | Use `length >= 2` in the predicate | `post(1, false)` false → true | 2 |
| `upper-bound` | Test `length < 4096` | `valid_length(4096)` true → false | 1 |
| | Use `length <= 4095` in the predicate | `post(4096, false)` false → true | 2 |
| `narrow-pre` | Require `x < 254` | `increment.pre(254)` true → false | 1 |
| `other-result` | Replace `r == x + 1` with `r >= x + 1` | `increment.post(0, 2)` false → true | 32,385 |
| `post-guard` | Evaluate the addition when `r >= x` | `increment.post(255, 255)` false → panic | 1 |
| `avoid-panic` | Return `x` instead of adding at 255 | `increment(255)` panic → 255 | 1 |

[oracle.rs](oracle.rs) takes the pinned Rust file verbatim as macro input.
It emits the original function blocks and evaluates the attribute expressions
as separate predicates, with overflow checks enabled. This measures the
Rust expressions independently of hax attribute expansion. [Observe.lean](Observe.lean)
executes the actual extracted definitions. The unedited copy must agree with
rustc on all 78,345 observations. Each edit must produce the listed minimum
and count for each changed definition. The order is ascending input, then
ascending candidate result, with `false` before `true`. The comparison covers
all 256 byte inputs and all 65,536 byte input and candidate pairs. For
lengths it covers 0 through 4097 and `u32::MAX`, including both Boolean
candidates. Every smaller input than each reported witness is covered.
The counts for lengths describe that sample. These executable comparisons
rely on rustc, the observer and Lean's evaluator. They contribute no
premises to the kernel proofs.

## What the kernel establishes

In the 0.7.0 baseline, each synchronized trial must pass all five
unconditional equalities of `RustM` functions. Those compare the extracted
bodies, the one precondition and both postconditions with their source
models on every input, including failures and arbitrary candidate results.
The [spec audit](../../lean/SpecAudit.lean) checks the actual assembly and
proves `subject.<name>.spec.correspondence`. Under a successful true
precondition, or unconditionally for `valid_length`, the contract requires
some successful return whose postcondition succeeds with `true`.
The [source audit](../../lean/CorrespondenceAudit.lean) combines these
results with `subject.<name>.spec.proof` to derive
`Verificable.Source.<name>.correct`. The script checks both targets and
requires fresh `leanchecker -v` replays of `Correspondence`, `Check` and
`VerificableProof`. The original proof used four goals for `increment`
and three for `valid_length`. The audited axiom list contained only
`propext`, `Classical.choice` and `Quot.sound`.

For example, the edited increment theorem applies to the edited definition
and its edited predicate. Its success says nothing about returning 1 at
zero in the original Rust. The `other-result` change preserves the actual
return on every admitted input. The final two changes affect only inputs
outside the precondition. These distinctions explain why checking just
successful calls against their own postcondition would miss them.

## Checking the independent AST

The `--semantics` mode requires the 0.8.0 generator with
`Verificable.Semantics` in `Correspondence.lean`. It still requires the
unedited copy to replay. On synchronized edits it expects all five older
`RELATED` messages and failures in the independent correspondence theorems
for exactly the changed definitions. It locates each error in Lean's JSON
diagnostics and reads the corresponding `Verificable.Source` reference
from the theorem statement. A missing theorem, unexpected diagnostic,
tool failure or changed witness fails the experiment. The rejected module
supplies no proof object for replay.

## Results with the independent expression check

On macOS arm64 the 0.8.0 candidate accepted the original two contracts
and replayed all three modules in the unchanged control. Each copy had
78,345 Rust observations to compare. Changing only the extraction still
failed in the original source equalities in all seven cases. After making
the matching changes to the source model, all seven failed in the new
compilation equalities for exactly the edited parts. Three cases changed
both a body and its postcondition. The others changed a precondition, a
postcondition, its evaluation order or an overflow outcome.

The full candidate run took 257.2 seconds, including 94.1 seconds in the
fresh CLI and 34.6 seconds in the unedited control. Machine load and
cache waits varied between versions, so these times do not measure the cost
of adding the check. The experiment fixes the third reading of the Rust
expressions. It cannot detect a mistake shared by all readers, prove that
the parser is faithful, or characterize other Rust programs.
