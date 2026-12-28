# Verificable

[![Verify](https://github.com/gosuda/verificable/actions/workflows/verify.yml/badge.svg)](https://github.com/gosuda/verificable/actions/workflows/verify.yml)
[![crates.io](https://img.shields.io/crates/v/verificable.svg)](https://crates.io/crates/verificable)

Check Rust functions and their Rust contracts from a single file. Verificable
runs **cargo hax → Charon → Aeneas → Lean**, sends the remaining verification
conditions to Vermilion's `vrml` tactic, audits the resulting theorems and
replays the proof module with Lean's kernel. This is an experimental, narrow
verifier for scalar functions.

## Agent Skill

From the **target project root**, install just the
[Verificable skill](https://github.com/gosuda/verificable/tree/main/skills/verificable)
from GitHub. With Node.js and npx, run this command and select **Project**.
Keep any existing skill unless you intend to replace it.

```sh
DISABLE_TELEMETRY=1 npx skills add gosuda/verificable --skill verificable -a codex
```

You can install the skill without cloning this repository or installing Cargo or Lean.
Without Node.js, give your agent the [raw SKILL.md](https://raw.githubusercontent.com/gosuda/verificable/main/skills/verificable/SKILL.md)
and ask it to save the file as `.agents/skills/verificable/SKILL.md` in
the project. For repeatable installs, replace `main` in that URL with a
reviewed commit SHA.

Open the project in [Codex](https://developers.openai.com/codex/skills/)
and check that `/skills` lists `verificable`. To run a proof, install the
[proof tools](#install-the-proof-tools) separately. With the
[example file](#try-it-in-an-empty-directory) in the project, try this request.

```text
$verificable Check packet.rs and report each theorem, its goals, axioms and replay result. Preserve the contracts.
```

<details>
<summary>Offline installation from an existing Verificable CLI</summary>

Export the exact skill bundled with the installed crate. The second
`mkdir` prevents overwriting an existing directory.

```sh
mkdir -p .agents/skills &&
  mkdir .agents/skills/verificable &&
  cargo verificable --print-skill > .agents/skills/verificable/SKILL.md
```

</details>

## Install the proof tools

Use a Linux x86-64 host with Git, a C toolchain, [rustup](https://rustup.rs/)
and [elan](https://github.com/leanprover/elan) on `PATH`. CI uses Ubuntu 24.04.
These commands leave the default Rust and Lean toolchains unchanged.

```sh
rustup toolchain install 1.100.1 --profile minimal
rustup toolchain install nightly-2026-11-25 --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
elan toolchain install leanprover/lean4:v4.36.0
cargo +1.100.1 install --locked --version '=0.5.1' cargo-hax
cargo +1.100.1 install --locked --version '=0.1.0' verificable
```

The library itself builds on Rust 1.89+. The commands above use the Rust
version tested for packaging. Charon uses its own nightly. You can also use
the [official cargo-hax binary](https://github.com/pereq-dev/hax/releases/tag/cargo-hax-v0.5.1)
as CI does. Expect several minutes and several GB of disk use on a cold
machine. First use needs network access for crates.io, GitHub releases,
Lean packages and the Mathlib cache. hax downloads and checks Charon and
Aeneas against its release manifest.

## Try it in an empty directory

No Cargo project, hax.toml, Lake files or handwritten Lean are needed. Save
the following as `packet.rs` anywhere, including outside a Rust project.

```rust
#[hax_lib::requires(x < 255)]
#[hax_lib::ensures(|result| result > x)]
pub fn increment(x: u8) -> u8 {
    x + 1
}

#[hax_lib::ensures(|accepted| accepted == (length >= 1 && length <= 4096))]
pub fn valid_length(length: u32) -> bool {
    length != 0 && length < 4097
}
```

```sh
cargo verificable packet.rs
```

The first function must return a strictly larger byte without overflowing
whenever `x < 255`. The second must accept **exactly 1 through 4096** for all
`u32` inputs. A successful run reports two checked theorems, with two and
three residual goals respectively. The final line lists the winning
Vermilion rungs in trace order.

To see a real regression, change only `length < 4097` to `length < 4096`.
Run again with a fresh output directory.

```sh
sed 's/length < 4097/length < 4096/' packet.rs > rejected.rs
cargo verificable --keep rejected-run rejected.rs
```

The proof for `valid_length` should fail. The concrete counterexample is
4096, where the changed function returns false and its unchanged contract
requires true. In general, a failed proof search means the goal is open.
An independent witness is needed to call the contract false.

## Library and agent use

Add `verificable = "=0.1.0"` to an application's dependencies or run
`cargo add verificable@=0.1.0`. The same external tools are required.
For example, with `packet.rs` in the application root, use this `src/main.rs`.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = std::fs::read_to_string("packet.rs")?;
    let report = verificable::verify(&source)?;
    for theorem in report.theorems {
        println!("{}: {} goals, {:?}", theorem.name, theorem.conditions, theorem.axioms);
    }
    Ok(())
}
```

`Verifier` exposes the same timeout, retention and verbosity controls as
the CLI. Supply `-` for standard input. Use `--verbose` to see stages and
`--timeout SECONDS` to change the shared 2700-second budget for commands
and the dependency lock. Use `-- -case.rs` for paths beginning with a dash.
Use `--version`, `--help` and `--print-skill` only by themselves. For CI, run
`cargo verificable FILE.rs` and require exit 0 with the expected
`verified subject.<name>.spec.proof` records and final `replayed` count.
There is no interactive proof repair.

| Exit | Meaning for a verification run |
| --- | --- |
| 0 | Every target passed the proof, audit and replay checks |
| 1 | Vermilion exhausted its ladder with an open goal |
| 2 | Usage, unreadable input, syntax or unsupported file |
| 3 | Tool, compilation, workspace or evidence failure |
| 124 | Time budget exhausted |

`--keep NEW_DIR` creates a private directory **after** input validation.
Unreadable, malformed or unsupported inputs rejected at that stage create
no directory. Its parent must exist and `NEW_DIR` must be new. Once created,
it retains work up to the last completed or failing stage. Inspect
`hax.log`, `extract.log`, `prove.log`, `audit.log`, `replay.log` and
`proofs/lean/{Subject/Extraction,VerificableProof.lean}` as available. These files
can contain source, paths and compiler diagnostics. Keep them private.
Normally the per-run directory is removed.

## Reusing dependencies

Verificable shares pinned Lake packages and their builds between calls.
It also shares the Lean and intermediate build outputs of the twelve
Vermilion modules. The default location is `$XDG_CACHE_HOME/verificable`
or `~/.cache/verificable`. Use `--verbose` to see the active directory.
The OS, architecture, Aeneas CI mode, Lean and hax revisions and Lake
manifest determine the package directory. A separate key covers the
bundled tactic sources.

Each invocation still creates a fresh subject crate, LLBC, extraction,
proof and audit modules, and logs. It runs Lake's dependency and build
checks, `vrml`, the axiom audit and kernel replay anew. Lake checks module
traces and can rebuild missing outputs. A file lock protects the shared
directories through replay. Lock waits count against the timeout.

Use only trusted local caches. Lake build metadata can contain paths.
A retained directory has links to shared dependencies, so treat them as
read-only. For an isolated build, including when inspecting or changing
retained files, use `cargo verificable --no-cache packet.rs` or set
`Verifier::reuse_dependencies` to `false`. To start over after an interrupted
checkout, set `XDG_CACHE_HOME` to a fresh absolute directory. Cargo, hax,
elan and Mathlib maintain their own caches independently.

## What is covered

- A standalone Rust 2024 file with at least one free function. **Every**
  function needs one `#[hax_lib::ensures(|result| ...)]` and may have one
  `#[hax_lib::requires(...)]`. Use simple lowercase ASCII names starting
  with a letter, with digits and underscores allowed afterwards.
- One or more by-value arguments and an explicit return type from `u8`,
  `u16`, `u32`, `u64` and `bool`. The syntactic subset includes literals,
  names, parentheses, arithmetic, comparisons, `!`, `&&`, `||`, immutable
  local bindings and expression-valued `if/else`.
- Unsupported constructs such as external calls, modules, other macros,
  `cfg`, generics, loops, references, mutation and unsafe code are rejected.
  Rust type checking, translation and the proof tactics can reject additional
  inputs. In particular, an extraction that changes the target name, leaves
  no residual goal for a function, or never reaches a ladder discharge is
  refused. The tool checks the file in isolation. It does not inspect a
  surrounding project's dependencies, features or build settings.

## Proof path and trust

The generated package uses the pinned `hax-lib` and the original source bytes.
Verificable takes each theorem statement from hax's
`Subject/Extraction/ProofObligations.lean`. The template itself contains
`sorry` and is never imported as proof. Verificable checks target coverage
and replaces the template proof with unfolding, `hax_mvcgen`, goal tracing
and `all_goals vrml`. Lean verifies the proof of the actual extracted
`subject.<name>.spec`, which describes panic freedom and the postcondition
under the supplied precondition in the hax model.

[Audit.lean](https://github.com/gosuda/verificable/blob/main/lean/Audit.lean)
checks the kernel declaration kind and its full argument list in order,
requires concrete function and postcondition definitions and the expected
precondition, and checks that the generated spec references them. It calls
`Lean.collectAxioms` on each theorem. Only `propext`, `Classical.choice`
and `Quot.sound` are allowed. This rejects `sorryAx`, extra assumptions and
unapproved axioms. Lean emits structured JSON diagnostics. Code 1 requires only ladder
exhaustion errors and a Lean exit status of 1. Mixed errors, unreadable
diagnostics and transcripts over 4 MiB fail as tool or evidence errors.
The final `leanchecker -v VerificableProof` replays the new
module against its imports. A successful tool exit without matching proof,
trace, audit and replay evidence is insufficient.

Trust the input, host, installed binaries, dependencies and caches. Run
untrusted code in an isolated environment. This tool does not sandbox Cargo
or Lean. It relies on the Rust compiler, Charon and Aeneas translation,
the [hax models and assumptions](https://pereq.dev/hax/manual/faq/trust/),
the generated specification, this connector and Lean's kernel. Replay trusts
imported modules. The result does not certify a compiled binary or prove
that a precondition is satisfiable or that the contract meets your intent.

## Pinned components and comparison

| Component | Revision |
| --- | --- |
| [cargo-hax and hax-lib](https://github.com/pereq-dev/hax/tree/c11a456ec29ac39154cd5e98bc5a9dab26496b39) | 0.5.1 |
| [Charon](https://github.com/AeneasVerif/charon/releases/tag/nightly-2026.12.03) | nightly-2026.12.03 |
| [Aeneas](https://github.com/pereq-dev/aeneas/tree/cfd79c8dfbf5c40cce1fb0bcf0cd0698ba648139) | build-cfd79c8 |
| [hax-lean](https://github.com/cryspen/hax-lean/tree/4ab7afa35b8f0e0d7902d7c660875d93af4ad88e) | v0.3.46 |
| [Lean](https://github.com/leanprover/lean4/releases/tag/v4.36.0) and [Mathlib](https://github.com/leanprover-community/mathlib4/tree/fc4f59e577feb1a4956671bc04ac18aaaf8cd842) | v4.36.0 |
| [Vermilion](https://github.com/ilyasergey/vermilion/tree/7c83bbca96940538eb282a67ca923893e5aa0e06) | 7c83bbca96940538eb282a67ca923893e5aa0e06 |

The connector uses Ilya Sergey and contributors' **Lean tactic modules**.
The [Vermilion pipeline](https://github.com/ilyasergey/vermilion/blob/7c83bbca96940538eb282a67ca923893e5aa0e06/DESIGN.md)
normally starts from Verus. This crate uses hax for extraction and verification
condition generation. It does not run Verus, `vrml_gen`, `vrml_check`, SMT
or cvc5. Vermilion targets Lean 4.33.0. To use hax's 4.36.0 environment,
the vendored `Vermilion.Obligations` omits the final lean-smt rung and its
setup. Its Lean-native ladder, `vrml` macro and other eleven source modules
are preserved. See [NOTICE](https://github.com/gosuda/verificable/blob/main/NOTICE)
and [Apache-2.0](https://github.com/gosuda/verificable/blob/main/LICENSE).

Run `bash ci/upstream.sh` in a source checkout to reproduce all twelve
vendored modules from the pinned commit and the
[SMT exclusion patch](https://github.com/gosuda/verificable/blob/main/ci/without-smt.patch).
The [unmodified upstream control](https://github.com/gosuda/verificable/actions/runs/52264858119)
also closed all five hax goals using `grind` inside `vrml`. That run tested
cvc5 separately with `cvc5Smoke`. The crate needs no SMT solver.

## Evidence

The [installed package run](https://github.com/gosuda/verificable/actions/runs/52264563282)
shows both generated theorems, their axiom lists and five
`[vrml.ladder] discharged by grind` traces. Removing only `vrml` leaves
open goals, including the comparison between `length < 4097` and
`length <= 4096`. The [hax tutorial](https://pereq.dev/hax/manual/lean/tutorial/panic-freedom/)
baseline with `grind` alone also succeeds. These examples demonstrate the
integration without establishing an advantage over `grind`.

The [verification workflow](https://github.com/gosuda/verificable/actions/workflows/verify.yml)
re-extracts the mutated implementation, compares generated contracts and
reproduces the boundary error in native Rust. It also checks
[a Lean witness](https://github.com/gosuda/verificable/blob/main/ci/Witness.lean)
against the mutated extraction to refute the specification at 4096.

In a checkout, `cargo test --locked` runs fixed-seed property tests on
the input parser and proof records, including duplicate records that hide
a missing target. These tests use `proptest` only during development.
To run the diagnostic tests with Python 3 and Lean, use
`(cd lean && ELAN_TOOLCHAIN=leanprover/lean4:v4.36.0 python3 ../ci/diagnostics.py)`.
The test compiles the production Lean classifier once and varies record
order, syntax, output length and combinations of failures.
