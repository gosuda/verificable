---
name: verificable
description: Use Verificable to check scalar Rust for panic freedom or hax_lib contracts, register those checks with cargo test, and diagnose open goals or tool failures.
---

# Check Rust with Verificable 0.1.0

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

For user-wide installation with Node.js and Git, use
`DISABLE_TELEMETRY=1 npx skills add gosuda/verificable --skill verificable --global`
and choose compatible agents. Alternatively, save [the skill from GitHub](https://raw.githubusercontent.com/gosuda/verificable/main/skills/verificable/SKILL.md)
or the output of `cargo verificable --print-skill` as `verificable/SKILL.md`
in a supported skills directory. Preserve existing files. Each Cargo
package opts into tests separately.

## Verify the file

Use one standalone Rust 2024 file. Each free function needs at least one
by-value parameter and an explicit return type. Use lowercase ASCII names and
`u8`, `u16`, `u32`, `u64` or `bool`. Simple arithmetic, comparisons, Boolean
operators, immutable lets and `if/else` are supported. Calls, other macros,
modules, loops, mutation, references and generics are outside the subset.
An inline private `#[cfg(test)] mod tests` may remain. Cargo runs those
tests only for a file compiled into a test target. Registering a standalone
file reads its text and leaves its unit tests unregistered.
Report unsupported code without claiming wider coverage.
Standalone checks require no project settings or handwritten Lean.

- With no annotations, `mode=panic-freedom` checks every input for panics.
  Verificable adds a true postcondition to a temporary copy. For example,
  `if x < 255 { x + 1 } else { x }` guards a byte addition. Unconditional
  addition overflows at 255. This mode cannot infer a packet length policy.
- For `mode=contracts`, give every function a `#[hax_lib::ensures]`
  and optionally a `#[hax_lib::requires]`. Mixed files and lone preconditions
  fail. Require this mode for functional guarantees.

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

## Register checks in a repository

When asked to set up testing, inspect the package manifest and existing
tests. From the package root, add a direct dev-dependency only if missing.
Register one supported file once. Use bare `init` for `src/lib.rs`.

```sh
cargo add --dev 'verificable@=0.1.0'
cargo verificable init packet.rs
cargo test
cargo test --test verificable -- --nocapture
```

Keep existing `tests/verificable.rs` and other tests intact. Review the
registered path and mode. A file registered with contracts uses
`verify_contracts` so deleting the last contract fails. Plain files use
`verify`. Installing the CLI alone never registers a test. Confirm that the
test ran, inspect the report, fix root causes and rerun the full suite.

For a repository review, read the docs, callers and tests. Identify invariants
and boundaries, strengthen contracts on supported functions and add regression
tests without excluding valid inputs. Preserve existing assertions. Separate
proofs, test observations, unsupported code and blockers in the final report.

## Interpret and report

Report the path, command, status, mode, theorem names, goal counts, axioms
and replay result. The following codes apply to direct file checks. Registration,
version, help and skill export never verify code. Cargo reports failures
through its own test harness.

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
