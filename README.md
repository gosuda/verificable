# Verificable

[![Verify](https://github.com/gosuda/verificable/actions/workflows/verify.yml/badge.svg)](https://github.com/gosuda/verificable/actions/workflows/verify.yml)
[![crates.io](https://img.shields.io/crates/v/verificable.svg)](https://crates.io/crates/verificable)

**Write contracts in Rust. Check the proofs with Lean 4.**

Give your agent one Rust file. Verificable reports each function's theorem,
goal count, axioms and kernel replay result. You write no Lean and configure
no project.

## Why Verificable?

[`cargo hax into lean`](https://pereq.dev/hax/manual/lean/tutorial/panic-freedom/)
extracts Rust and its contracts into a Lean project with proof obligations.
You still need to prove them by hand or with automation.
Use hax directly for complex crates or custom proofs.

For a [supported file](#scope-and-trust), `cargo verificable packet.rs`
runs hax and Vermilion's `vrml`, audits the expected theorems and their
axioms, and reports success only after Lean's kernel replays the proofs.
Distinct exit codes let an agent tell open goals from invalid input, tool
failures and timeouts.

## Agent Skill

From your **project root**, install the
[Verificable skill](https://github.com/gosuda/verificable/tree/main/skills/verificable)
directly from GitHub with Node.js, npx and Git.

```sh
DISABLE_TELEMETRY=1 npx skills add gosuda/verificable --skill verificable -a codex
```

Select **Project** and answer **No** to the optional `find-skills` prompt.
Keep existing files. The installer handles the clone. You only need Cargo
and Lean when you [run a proof](#install-the-proof-tools).

**Without Node.js or Git**, ask your agent to save the
[raw SKILL.md](https://raw.githubusercontent.com/gosuda/verificable/main/skills/verificable/SKILL.md)
as `.agents/skills/verificable/SKILL.md`. For repeatable installs, replace
`main` in the URL with a reviewed commit SHA.

Open the project in [Codex](https://developers.openai.com/codex/skills/).
Check that `/skills` lists `verificable`, then try this prompt with
[packet.rs](#try-it-in-an-empty-directory).

```text
$verificable Check packet.rs. Preserve the contracts and report each theorem, its goals, axioms and replay result.
```

<details>
<summary>Already have the CLI? Export its bundled skill offline</summary>

Run this from the project root. The second `mkdir` protects existing files.

```sh
mkdir -p .agents/skills &&
  mkdir .agents/skills/verificable &&
  cargo verificable --print-skill > .agents/skills/verificable/SKILL.md
```

</details>

## Install the proof tools

Use Linux x86-64 with Git, a C toolchain, [rustup](https://rustup.rs/) and
[elan](https://github.com/leanprover/elan) on `PATH`. CI runs on Ubuntu 24.04.

```sh
rustup toolchain install 1.100.1 --profile minimal
rustup toolchain install nightly-2026-11-25 --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
elan toolchain install leanprover/lean4:v4.36.0
cargo +1.100.1 install --locked --version '=0.5.1' cargo-hax
cargo +1.100.1 install --locked --version '=0.1.0' verificable
```

The crate supports Rust 1.89+. Charon uses the pinned nightly. Allow several
minutes, several GB and network access on first use. hax downloads and
checks Charon and Aeneas. Lake fetches Lean packages and Mathlib artifacts.
CI tests both the crates.io build of cargo-hax and its
[official binary](https://github.com/pereq-dev/hax/releases/tag/cargo-hax-v0.5.1).

## Try it in an empty directory

Save this file as `packet.rs`. You can run it outside a Cargo project.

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

`increment` returns a larger byte without overflowing whenever `x < 255`.
`valid_length` accepts exactly **1 through 4096** across all `u32` inputs.
Expect two goals for `increment`, three for `valid_length` and a final
`replayed 2 theorem(s)` line listing the five Vermilion discharges.

Change only the upper bound in the implementation and run again.

```sh
sed 's/length < 4097/length < 4096/' packet.rs > rejected.rs
cargo verificable --keep rejected-run rejected.rs
```

The command exits 1. An open goal alone tells you that proof search failed.
Here, **4096** is an independent counterexample. The implementation returns
false where the unchanged contract requires true. CI checks this in both
[native Rust](https://github.com/gosuda/verificable/blob/main/ci/negative.sh)
and [Lean](https://github.com/gosuda/verificable/blob/main/ci/Witness.lean).

## Use the library

Run `cargo add verificable@=0.1.0`, put `packet.rs` in the application root
and use this `src/main.rs`. The library runs the same external tools.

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

## Read the result

For CI, run `cargo verificable FILE.rs`. Require exit 0, one
`verified subject.<name>.spec.proof` record per expected function and a
matching `replayed` count. The standalone options `--help`, `--version`
and `--print-skill` never run proofs.

| Exit | Meaning for a verification run |
| --- | --- |
| 0 | Every target passed proof, audit and kernel replay |
| 1 | Vermilion exhausted its tactics with an open goal |
| 2 | Invalid invocation, unreadable file or unsupported input |
| 3 | Tool, compilation, workspace or evidence failure |
| 124 | Timeout |

Use `-` for stdin, `-- -case.rs` for a path starting with a dash and
`--verbose` for stages. `--timeout SECONDS` changes the 2700-second budget
for commands and lock waits. Use `Verifier` to set timeouts and verbosity in Rust.

`--keep NEW_DIR` creates a private directory after input validation. Its
parent must exist and the directory must be new. Early input rejection
creates nothing. Inspect `hax.log`, `extract.log`, `prove.log`, `audit.log`,
`replay.log` and `proofs/lean/` as available. Keep these files private.

## Reuse dependencies

Verificable caches Lake packages and Vermilion build outputs under
`$XDG_CACHE_HOME/verificable` or `~/.cache/verificable`. It separates builds
by OS, architecture, Aeneas CI mode, Lean and hax revisions, Lake manifest
and tactic sources. Lake checks build traces on every run. A file lock
protects shared builds through replay.

Every run creates a fresh Rust crate, extraction, proofs, audit and logs.
Verificable disables Lake's external artifact store for its child processes.
Use trusted local caches and treat shared links in retained directories as
read-only. Lake build processes inherit the lock through an empty stdin.
Interrupting the verifier can leave a build running. Before reusing the
cache, confirm that the previous build has exited or point `XDG_CACHE_HOME`
at a fresh absolute directory. To isolate a build, use `--no-cache` or set
`Verifier::reuse_dependencies` to `false`. Cargo, hax, elan and Mathlib
also maintain their own caches.

## Scope and trust

- Use a standalone Rust 2024 file with at least one free function. Each
  needs one `#[hax_lib::ensures]` and optionally one `#[hax_lib::requires]`.
  Use lowercase ASCII names starting with a letter. Digits and underscores
  can follow.
- Give each function at least one by-value parameter and an explicit return
  type. Use `u8`, `u16`, `u32`, `u64` or `bool`. Write simple arithmetic,
  comparisons, Boolean operators, immutable lets and `if/else` expressions.
- Calls, other macros, modules, loops, mutation, references, generics, unsafe
  code and `cfg` fall outside this subset. Translation or proof search may
  also fail. Verificable checks the file in isolation from project settings.

**cargo hax → Charon → Aeneas → Lean** translates the original source.
Verificable takes theorem statements from `Subject/Extraction/ProofObligations.lean`,
discards the template proofs and unfolds the extracted functions and contracts.
`hax_mvcgen` generates conditions for panic freedom and the postcondition
under the precondition. Vermilion's `vrml` handles the remaining goals.

[The audit](https://github.com/gosuda/verificable/blob/main/lean/Audit.lean)
checks the exact target, arguments in order, concrete definitions and
contract references. `Lean.collectAxioms` permits only `propext`,
`Classical.choice` and `Quot.sound`. Missing obligations, zero residual
goals for a function, no ladder discharge across the file or any `sorryAx`
prevent success. `leanchecker -v VerificableProof` replays the module.
Mixed errors, malformed diagnostics and proof transcripts over 4 MiB
count as tool or evidence failures.

Trust the host, toolchain, dependencies, imports, translator, connector,
[hax models](https://pereq.dev/hax/manual/faq/trust/) and Lean kernel.
Run untrusted inputs in isolation. Verificable does not sandbox the tools,
certify machine code, establish satisfiable preconditions or decide whether
your contract captures your intent.

## Pinned components

| Component | Revision |
| --- | --- |
| [cargo-hax and hax-lib](https://github.com/pereq-dev/hax/tree/c11a456ec29ac39154cd5e98bc5a9dab26496b39) | 0.5.1 |
| [Charon](https://github.com/AeneasVerif/charon/releases/tag/nightly-2026.12.03) | nightly-2026.12.03 |
| [Aeneas](https://github.com/pereq-dev/aeneas/tree/cfd79c8dfbf5c40cce1fb0bcf0cd0698ba648139) | build-cfd79c8 |
| [hax-lean](https://github.com/cryspen/hax-lean/tree/4ab7afa35b8f0e0d7902d7c660875d93af4ad88e) | v0.3.46 |
| [Lean](https://github.com/leanprover/lean4/releases/tag/v4.36.0) and [Mathlib](https://github.com/leanprover-community/mathlib4/tree/fc4f59e577feb1a4956671bc04ac18aaaf8cd842) | v4.36.0 |
| [Vermilion](https://github.com/ilyasergey/vermilion/tree/7c83bbca96940538eb282a67ca923893e5aa0e06) | 7c83bbca96940538eb282a67ca923893e5aa0e06 |

Verificable uses Ilya Sergey and contributors' [Vermilion tactics](https://github.com/ilyasergey/vermilion/blob/7c83bbca96940538eb282a67ca923893e5aa0e06/DESIGN.md).
It skips Verus, `vrml_gen` and `vrml_check`. The
[patch](https://github.com/gosuda/verificable/blob/main/ci/without-smt.patch)
omits only the final lean-smt rung and setup from `Vermilion.Obligations`
for Lean 4.36.0. The Lean-native ladder, `vrml` macro and eleven other
modules match upstream. No SMT solver is necessary. See
[NOTICE](https://github.com/gosuda/verificable/blob/main/NOTICE) and
[Apache-2.0](https://github.com/gosuda/verificable/blob/main/LICENSE).

## Evidence

The [installed package run](https://github.com/gosuda/verificable/actions/runs/52264563282)
records five `[vrml.ladder] discharged by grind` traces. Removing `vrml`
leaves goals open. The [hax tutorial](https://pereq.dev/hax/manual/lean/tutorial/panic-freedom/)
baseline with `grind` alone also succeeds, so these examples show no
advantage over `grind`. The [unmodified upstream control](https://github.com/gosuda/verificable/actions/runs/52264858119)
reports the same five discharges and tests cvc5 separately.

[CI](https://github.com/gosuda/verificable/actions/workflows/verify.yml)
compares cold and warm builds, re-extracts the mutation, checks the witness
and runs the skill and library examples. In a checkout, run these checks
to compare the vendored sources, exercise fixed-seed property tests and
classify generated diagnostic streams with the production Lean module.

```sh
bash ci/upstream.sh
cargo test --locked
(cd lean && ELAN_TOOLCHAIN=leanprover/lean4:v4.36.0 python3 ../ci/diagnostics.py)
```
