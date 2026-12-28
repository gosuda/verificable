---
name: verificable
description: Verify standalone scalar Rust functions with hax_lib contracts using cargo verificable, or diagnose open goals, rejected inputs and tool failures from those checks.
---

# Check a Rust contract with Verificable 0.1.0

Verify the user's actual file. Keep the implementation and contracts intact
for the first run. Never weaken a postcondition, strengthen a precondition,
drop a target or edit generated Lean to get a pass.

## Check the environment

Use Linux x86-64 with Git, a C toolchain, rustup and elan.

```sh
cargo verificable --version
cargo hax --version
rustup run nightly-2026-11-25 rustc --version
elan run leanprover/lean4:v4.36.0 lean --version
```

Expect Verificable 0.1.0, cargo-hax 0.5.1 and Lean 4.36.0. First use needs
several minutes, several GB and network access for Charon, Aeneas, Lean
packages and caches. Use a trusted environment. External tools run without
a sandbox. No SMT solver is needed.

Report missing tools or provision them where authorized. In a disposable
environment with rustup and elan, install only missing prerequisites.

```sh
rustup toolchain install 1.100.1 --profile minimal
rustup toolchain install nightly-2026-11-25 --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
elan toolchain install leanprover/lean4:v4.36.0
tools=$(mktemp -d)
cargo +1.100.1 install --locked --root "$tools" --version '=0.5.1' cargo-hax
cargo +1.100.1 install --locked --root "$tools" --version '=0.1.0' verificable
export PATH="$tools/bin:$PATH"
```

For another Codex project, save [the skill from GitHub](https://raw.githubusercontent.com/gosuda/verificable/main/skills/verificable/SKILL.md)
as `.agents/skills/verificable/SKILL.md` there. Preserve existing files.
Offline, use the output of `cargo verificable --print-skill`.

## Verify the file

Use one standalone Rust 2024 file. Each free function needs at least one
by-value parameter, an explicit return type, one `#[hax_lib::ensures]`
and optionally one `#[hax_lib::requires]`. Use lowercase ASCII names and
`u8`, `u16`, `u32`, `u64` or `bool`. Simple arithmetic, comparisons, Boolean
operators, immutable lets and `if/else` are supported. Calls, other macros,
modules, loops, mutation, references and generics are outside the subset.
Report unsupported code without claiming coverage of a larger crate.
No project settings or handwritten Lean are required.

Use the actual path in place of `packet.rs`. Run the command directly so
its exit status is preserved. For a path starting with a dash, use
`cargo verificable -- -case.rs`.

```sh
cargo verificable packet.rs
```

For a standalone example, save this as `packet.rs` in a fresh directory.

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

## Interpret and report

Report the path, command, status, theorem names, goal counts, axioms and
replay result. Version, help and skill export never verify code.

- **0** requires one `verified subject.<name>.spec.proof` record per
  function with positive goal counts, followed by the matching `replayed`
  count and `vrml=` ladder trace. Report any missing evidence as inconclusive.
  The example has two goals for `increment`, three for `valid_length` and
  `replayed 2 theorem(s)`. Only `propext`, `Classical.choice` and `Quot.sound`
  are allowed. The result covers panic freedom and the extracted contracts
  under their preconditions. Check separately for impossible preconditions.
- **1** means Vermilion left a goal open. A failed search alone proves no
  counterexample. Reproduce any claimed witness independently in Rust.
  For example, changing only `length < 4097` to `length < 4096` in a scratch
  copy rejects 4096, which the unchanged contract accepts.
- **2** means usage or input rejection. **3** means a tool, workspace or
  evidence failure. **124** means timeout. Every other failure is inconclusive.

For diagnostics, use `cargo verificable --verbose --keep NEW_DIR packet.rs`
with a fresh path under an existing private directory. Input rejection can
precede directory creation. For initial tool failures, check `NEW_DIR/hax.log`
and the CLI error. Inspect `extract.log`, `prove.log`, `audit.log`
and `replay.log` as available. Keep logs private. Each run checks fresh
proofs. Use `--no-cache` to bypass shared Lake builds. Use `--timeout SECONDS`
to change the default 2700-second budget when appropriate. After an
authorized fix, rerun the same contracts and report the new evidence.
