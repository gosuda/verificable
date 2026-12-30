# Verificable

**Lean + Property Based Testing + Deterministic Simulation Testing == Verificable**

<p align="center">
  <a href="https://github.com/gosuda/verificable/actions/workflows/verify.yml"><img src="https://github.com/gosuda/verificable/actions/workflows/verify.yml/badge.svg" alt="Verify"></a>&nbsp;
  <a href="https://crates.io/crates/verificable"><img src="https://img.shields.io/crates/v/verificable.svg" alt="crates.io"></a><br>
  <a href="https://depot.dev?utm_source=gosuda"><img src="https://depot.dev/badges/built-with-depot.svg" alt="Built with Depot"></a>
</p>

<p align="center">
  <img src="https://raw.githubusercontent.com/gosuda/verificable/c545775c66f3c7c4ef406a907fb951b7f9d8d12f/demo/asciinema/refunds/refunds.gif" alt="Both buyers read ₩10,000 and write ₩3,000. Four split schedules approve both ₩7,000 requests. All CAS and mutex schedules approve just one.">
</p>

Two buyers each requested ₩7,000 from a seller with ₩10,000.
All three implementations left **₩3,000** in the account, but one approved
**₩14,000** in refunds.

Review the LLM's [Rust contract](https://github.com/gosuda/verificable/blob/v0.4.0/demo/seller-balance/policy.rs)
for one debit per approval. `hax_lib::requires` defines valid inputs.
`hax_lib::ensures` constrains results. hax automatically translates
supported Rust functions and contracts into Lean for proof. Verificable
tests other supported contracts with generated inputs.
[Mutation testing](#mutation-testing) changes one operation in a copy of
the code to see whether your tests catch the mistake. [Fault injection](#fault-injection)
lets you drop a reply after a refund succeeds and check that retrying
the same request pays the buyer only once.

- **Lean 4** proves the contract for the pure `next_balance` calculation.
  In a separate [two-buyer model](https://github.com/gosuda/verificable/blob/v0.4.0/examples/lean_schedule/Proofs.lean),
  it proves that compare-and-exchange (CAS) and mutex updates conserve funds.
- **PBT varies the inputs.** With different balances, amounts and operations,
  [`locked` and `cas`](https://github.com/gosuda/verificable/blob/v0.4.0/demo/seller-balance/balance.rs)
  each passed **1,000** isolated calls.
- **DST varies the order.** With both requests fixed at ₩7,000, separate
  reads and writes approved both refunds in **4/6** schedules. CAS did so
  in **0/6** and a mutex in **0/2**.

In the **Verificable 0.4.0** refund example, PBT draws one balance and two
amounts per case. DST explores schedules for those same inputs.
A separately written Lean model lists possible transitions. Rust's
scheduler [sends Lean only the chosen order](https://github.com/gosuda/verificable/blob/v0.4.0/examples/lean_schedule/batch.rs#L150-L165).
Lean recomputes balances and approvals. [Rust compares them at every step](https://github.com/gosuda/verificable/blob/v0.4.0/examples/refund_schedule/compare.rs#L43-L76).
A separate virtual network simulates lost replies. Replay failures with
their inputs and events.

<details>
<summary>Replay the double refund locally (24 seconds)</summary>

The GIF and [asciicast](https://raw.githubusercontent.com/gosuda/verificable/v0.4.0/demo/asciinema/refunds/refunds.cast)
are in the Git checkout only. The crates.io package omits both.

```sh
asciinema play demo/asciinema/refunds/refunds.cast
```

</details>

<details>
<summary>Run 35 refund cases and replay the failures</summary>

Run the [combined example](https://github.com/gosuda/verificable/tree/v0.4.0/examples/refund_schedule)
from the [0.4.0 checkout](https://github.com/gosuda/verificable/tree/v0.4.0)
with Rust 1.89 or later, Lean 4.36.0 and Lake. Use a fresh filename for
each recording.

```sh
cargo run --locked --quiet --example refund_schedule
cargo run --locked --quiet --example refund_schedule -- record refunds.json
cargo run --locked --quiet --example refund_schedule -- replay refunds.json
```

Seed 0 gives **3 fixed and 32 generated inputs**. For each, the example
compares Rust thread steps with Lean and checks a separate virtual network
where a lost reply triggers a retry. It explores every modeled order for
these inputs. Replay checks only the saved paths, including the split
update that approved ₩14,000 and a smaller case that approved ₩2 from ₩1.

**Why vary both?** A faulty CAS can decline a refund after a conflict.
A single call never hits that conflict. With two ₩7,000 requests, one
decline looks right. Change the second request to ₩3,000 and both must
succeed. The working CAS retries and leaves ₩0, as the replay shows.

The 0.2.0 CLI already supported Lean proofs and single-call property tests.
Those checks run separately from this simulation.

</details>

[Read the trace and reproduce it](https://github.com/gosuda/verificable/blob/v0.4.0/demo/asciinema/refunds/README.md)
· [Install the proof tools](#install-the-proof-tools)

Give your agent a Rust project or file. The [Agent Skill](#agent-skill)
helps it report what it proved, what it tested and what it skipped.

<details>
<summary>Watch a stale cancellation release someone else's reservation (32 seconds)</summary>

<img src="https://raw.githubusercontent.com/gosuda/verificable/2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/comparison.gif" width="100%" alt="On the left, Verificable (ON) leaves a proof goal open. A separate Rust test reproduces the bug and a one-line fix passes both checks. On the right, Normal Tests (OFF) stop at TESTS PASSED / BUG UNDETECTED.">

</details>

## Why Verificable?

**Start with an existing `#[test]`.** The [CLI](#install-the-cli) alone gives
you a [read-only preview](#generalize-an-existing-rust-test). No config file
or `init` step is required.

```sh
cargo verificable generalize
```

Review the proposed rule. Should `amount <= paid` hold for every refund?
In a trusted project, add property tests alongside the originals and run
both. This requires neither Lean nor a new dependency.

```sh
cargo verificable generalize --all-tests --write
cargo test
```

For **PBT in DST**, add `verificable` as a direct dev-dependency and
[write a `dst_test!` scenario](#register-deterministic-simulations) in
`tests/verificable_dst.rs`. For each `(paid, requested)` pair that `Cases`
generates, check `total_refunded <= paid` across different thread schedules
or when a virtual network delivers a request twice. Run `cargo test` again
to discover the scenario and prepare the lockfile.

With the [proof tools](#install-the-proof-tools) installed,
[check the whole project](#test-a-whole-project).

```sh
cargo verificable test --prove
```

Verificable discovers the same scenario, runs property tests and
[attempts Lean proofs](#combine-tests-and-proofs) for eligible functions.
It skips ordinary `#[test]` functions. [`tested` (exit 6)](#read-the-result)
means every selected target passed and at least one was only tested.

A correct subtraction can still lead to a double refund. In the
[failing schedule](https://github.com/gosuda/verificable/blob/v0.4.0/demo/asciinema/refunds/README.md#read-the-first-failing-schedule),
both buyers read ₩10,000 before either wrote ₩3,000. The second approval
left the balance unchanged.

You can prove the calculation without writing Lean or changing your
project. From a checkout with the [proof tools](#install-the-proof-tools)
installed, run this command.

```sh
cargo verificable --json demo/seller-balance/policy.rs
```

The [report](#read-the-result) says `verified` for `next_balance` after
Verificable closes 21 goals and Lean replays one contract theorem.
With no precondition, the proof covers every `u64` balance and amount
for both deposits and refunds.
Lean also [checks the translation](#how-lean-checks-the-translation) of
the calculation and its contract against the original Rust.

The property tests for `locked` and `cas` report `tested`, the seed and
the number of inputs. Each call ran alone. The two-buyer simulation
lets you replay the failed update one read or write at a time.

An open proof goal tells you where to investigate. In the
[reservation demo](#when-a-stale-cancellation-releases-a-new-reservation),
Verificable leaves a goal open for `cancel`. A Rust test confirms the bug.
Retrying an old cancellation returns `false` but releases another
customer's three reserved units.

To check a source file under `cargo test`, use [`cargo verificable init`](#run-with-cargo-test)
to register proofs or [`cargo verificable init --test`](#combine-tests-and-proofs)
to register proofs and property tests together.
Commit the generated test so your team and CI run it with `cargo test`.

<details>
<summary>How Verificable checks Lean proofs and selects tactics for three contracts</summary>

For a [supported file](#scope-and-trust), `cargo verificable packet.rs`
checks for panics or proves the contracts you write.

[`cargo hax into lean`](https://pereq.dev/hax/manual/lean/tutorial/panic-freedom/)
translates the Rust code and its contracts into Lean proof goals.
Verificable checks the translation, runs Vermilion's `vrml` on residual
goals, audits the expected theorems and their axioms, then asks Lean's
kernel to replay the proofs. [Exit codes](#read-the-result) distinguish
open goals, invalid input, tool failures and timeouts. Use hax directly
for complex crates or custom proofs.

Verificable usually tries `grind` first. For some inequalities with
products, it tries `nlinarith` first. If a tactic fails, Verificable
restores the goal and can try `simp_all` followed by `grind` or `nlinarith`.
In [three comparisons on identical goals](#where-tactic-selection-helps),
these combinations proved two contracts that the fixed order left open.
Both versions used the same pinned Vermilion revision without SMT.

| Rust contract | Goals | Vermilion, fixed order | Verificable, tactic chosen per goal |
| --- | ---: | --- | --- |
| [Grid expansion](https://github.com/gosuda/verificable/blob/main/demo/grid/grid.rs) (`added_cells`) | 8 | 1 open | Verified with `simp_grind` on the cell count |
| Lower unit price for the larger order (`savings`) | 15 | 2 open | Verified with `simp_nlinarith` and `simp_grind` |
| Threshold discount (`bulk_savings`) | 41 | Verified | Verified with `nlinarith` on goal 33 |

</details>

### Would your tests catch a double refund?

In a small store that pays a single 100-cent refund, we changed
`paid < cents` to `paid <= cents`. A test that checked only the first
payment passed both versions.

We then dropped the reply after the first payment and retried the
same request. The original store paid 100 cents in total. The mutant
paid 200. Both the real Tokio test and the deterministic simulation
caught the same mutation.

Use [fault injection](#fault-injection) to exercise the retry, then
[mutation testing](#mutation-testing) to check that the test catches
a broken payment rule.

### How far could an AI agent take an existing test suite?

In [bitcoin-rs at `dd053c9b`](https://github.com/gosuda/bitcoin-rs/tree/dd053c9b4a8520538af4bc6f1191084571202aa2),
**150 of 300 sampled tests** looked suitable for both a Lean model and
property-based testing in a deterministic simulation (PBT in DST).
At that rate, an AI agent could help extend **about 770 existing tests**
across the 1,533 flagged for concurrency, networking or Tokio.

Consider [a failed announcement followed by a successful delivery](https://github.com/gosuda/bitcoin-rs/blob/dd053c9b4a8520538af4bc6f1191084571202aa2/crates/node/src/p2p/block_announce.rs#L1909-L1941).
An agent could write a contract and a small Lean model for the rule
that a successful delivery clears the pending retry. A Rust test could
then vary when a peer disconnects, when its replacement connects and
when a new block arrives. After delivery, another retry should send nothing.

<details>
<summary>How we estimated the scope</summary>

A read-only `generalize` preview across seven workspaces found 6,974
distinct tests and one candidate for automatic `--write`. The estimate
above assumes an agent also writes contracts, Lean models and test adapters.
We did not convert tests or run proofs in bitcoin-rs for this estimate.

We sorted the 1,533 flagged tests by SHA-256 of the repository-relative
path, a colon and the one-based declaration line, then sampled the first
300. Two AI reviewers independently read each test. We counted it only
if both found a rule to model, an event the test could control and an
observable result to check as inputs or event order changed. Retrying
an input on real Tokio alone did not qualify.

The estimate counts test functions. Several can share one model.
A proof about a model covers its stated rules. The Rust simulation
checks only the inputs and schedules it explores.

</details>

## Agent Skill

Install the [Verificable skill](https://github.com/gosuda/verificable/tree/main/skills/verificable)
for your AI agents across projects. You need Node.js, npx and Git.
In a POSIX shell, run the following command.

```sh
DISABLE_TELEMETRY=1 npx skills add gosuda/verificable --skill verificable --global
```

In Windows PowerShell, use these commands.

```powershell
$env:DISABLE_TELEMETRY = '1'
npx.cmd skills add gosuda/verificable --skill verificable --global
```

Choose your agents and **Symlink** to share `~/.agents/skills/verificable`.
Answer **No** to the optional `find-skills` prompt. The installer handles
the clone. Skills install per user. Each package opts into [Cargo tests](#run-with-cargo-test)
separately. The skill needs no Cargo or Lean installation. See the
[proof tool setup](#install-the-proof-tools) to run checks.

**Without Node.js or Git**, save the
[raw SKILL.md](https://raw.githubusercontent.com/gosuda/verificable/main/skills/verificable/SKILL.md)
as `verificable/SKILL.md` in a skills directory your agent supports.
Preserve existing files. For repeatable installs, replace `main` in the
URL with a reviewed commit SHA.

Open your project and confirm that your agent lists `verificable`. Adjust
the `$verificable` invocation below to match your agent's syntax.

Ask the LLM to **check the contract against your requirements**. This
heuristic soundness check looks for cases where the code and contract
agree but both violate your policy. Lean checks the stated contract.
The [correspondence proofs](#how-lean-checks-the-translation) check the
translation. Neither establishes that the contract says what you meant.

In the [quota demo](#when-a-stale-cancellation-releases-a-new-reservation),
reserving one unit from `(5, 0, 0)` should return `true` and leave `(4, 1, 1)`.
With `amount > 1` in both the guard and `ensures`, the five existing tests
pass and Lean replays the proof. The [one-unit test](https://github.com/gosuda/verificable/blob/main/ci/intent.rs)
still fails. Run `python3 ci/intent.py` in a checkout with the CLI installed
to reproduce the Rust checks.

### Turn a refund policy into Rust tests

Give your LLM a requirement like this one.

```text
$verificable A shopper paid 10,000 won after a coupon for three identical
items. Let them return the items in separate batches. Ask me how to handle
rounding and invalid requests before coding.

Once I confirm the policy, predict each payout and the resulting order
state. Include the last won and a retry after a full refund. Write
ordinary Rust #[test] cases from those predictions so they can catch a
mistake shared by the code and contract. Then generalize the rules into
contracts and implement the refunds.

For a heuristic soundness check, compare each prediction with the code
and contract separately. Could a requires clause exclude the last valid
return or a request we must reject safely? Could an ensures clause allow
a wrong amount, an incorrect final state or a duplicate payout? Run the
tests and proofs. Report the policy, confirmed counterexamples, test
results, proved claims and remaining uncertainties separately.
```

**Agent** — Three refunds of 3,333 won leave one won unpaid. Which
return gets it? What if someone requests zero items or too many?

**Merchant** — Round down the **cumulative** refund after each return.
For `k` items returned so far, it is `floor(paid × k / purchased)`.
Pay the difference from the previous total. The last return must bring
the total to exactly what the shopper paid. Reject invalid requests
without changing the order.

The agent writes these expected payouts directly into
[Rust scenarios](https://github.com/gosuda/verificable/blob/main/demo/refund/refund.rs)
before implementing the rule. Each row starts with a fresh order.

| Items in each request | Refunds in won, in order | Total refunded |
| --- | --- | ---: |
| 1, 1, 1 | 3,333 → 3,333 → 3,334 | 10,000 |
| 2, 1 | 6,666 → 3,334 | 10,000 |
| 1, 2 | 3,333 → 6,667 | 10,000 |
| 1, 0, 3, 2 | 3,333 → rejected → rejected → 6,667 | 10,000 |

Requiring `units > 0` would hide the zero-item request in the last row.
Capping the total at 10,000 won alone would allow three payments of
3,333, leaving the shopper one won short. The first scenario requires
`Some(3334)` on the last return. After a full refund, another `refund(1)`
must return `None` and leave every field unchanged.

Run these commands from the checkout or unpacked crate.
With dependencies cached, the first runs the scenarios locally without
a BDD framework, service or API key. For the second,
[install the CLI and proof tools](#install-the-proof-tools).

```sh
cargo test --locked --test refund -- --nocapture
cargo verificable test --prove demo/refund/refund.rs
```

Expect **8 passed**, then **2 proved, 1 tested** (exit 6). Lean verifies
`cumulative` when `paid` and `returned` fit in `u32`, and
`OrderLine::record_return` for all inputs. Calling both helpers and returning
an `Option` puts `OrderLine::refund` outside the proof subset. On 1,000 inputs
its property test checks the order state and, for accepted returns, checks
the new total `T` against `T × purchased ≤ paid × k < (T + 1) × purchased`.
[Run the demo](#demos) to see the unit-price bug lose one won.

### Check [one file](#verify-a-specific-rule)

```text
$verificable Check packet.rs with --json. Do not edit files or install tools.
Predict boundary results from requirements, docs, callers and tests first.
Compare each with the code and contract separately. Flag a required input
the contract excludes or a wrong result it allows. For registration warnings,
preview with cargo verificable update-reduced only. Report gaps and
uncertainties separately from test results and each theorem's goals,
axioms and replay status.
```

### Generalize [existing Rust tests](#generalize-an-existing-rust-test)

```text
$verificable generalize my Rust tests. From the workspace root, run
cargo verificable generalize --json to preview unit and integration tests
in Cargo's default members. Do not edit files or run tests. Show each
candidate's location and proposed rule. For tests marked suggest or hold,
group the reasons and explain how to address each one without weakening
any assertions. List excluded modules separately.
```

Send this follow-up only after reviewing **all** the proposed additions.

```text
$verificable generalize the tests in this trusted workspace. I approve
all the candidates we reviewed. Repeat the preview at the workspace root
and stop if it changed. Run cargo verificable generalize --all-tests --write
to add property tests only for those candidates. Check the diff to confirm
every original test is intact. Run cargo test -- --show-output and report
the names and results of the original and generated tests that ran.
If no property tests ran, say so even on exit 0. Repeat the write command
and confirm it makes no further changes.
```

### Check test coverage and retry behavior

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

### Set up verification and fix failing tests

```text
$verificable Set up Verificable and run cargo test. Check prerequisites, add
the dev-dependency if missing and register a supported file without overwriting
tests. Derive regression tests from requirements and callers so they can
catch a bug shared by the code and contract. Write and run them for normal
inputs, boundaries, safe rejection and retries. Check the resulting state
where relevant. Fix root causes and keep assertions and contracts intact.
Preview changes with cargo verificable update-reduced. Only use --apply
with my explicit approval. Rerun the full suite and report uncertain
rules, tests, replayed proofs and blockers.
```

### Review the repository and strengthen contracts

```text
$verificable Review the entire repository for missing invariants. Cite the
requirement, caller, doc or test behind each rule. Flag conflicts. Before
reading guards or contracts, predict returns and final states for normal
inputs, boundaries, rejections and retries.

Check each prediction against the code and contracts separately. Can a
requires clause hide an input the function must handle? Can an ensures
clause admit a wrong return, a lost update or a duplicate payment? Give
concrete inputs and states for each gap. Reserve requires for caller
obligations. Write regression tests and strengthen contracts on supported
functions. Run cargo test and fix root causes without weakening checks or
narrowing inputs. Preview changes with cargo verificable update-reduced.
Only use --apply with my explicit approval. Rerun the suite. Report rules,
confirmed counterexamples, tests, proofs and open questions separately.
Treat open_goals as unproved and check any suspected bug independently.
```

<details>
<summary>Already have the CLI? Export its bundled skill offline</summary>

The 0.4.0 CLI exports guidance on proofs, property-based tests and
deterministic simulation with the Rust library. Older CLIs export their
own snapshots. Get the latest skill from
[GitHub](https://github.com/gosuda/verificable/tree/main/skills/verificable).

Run this inside a skills directory your agent supports. The `mkdir`
prevents overwriting an existing installation.

```sh
mkdir verificable && cargo verificable --print-skill > verificable/SKILL.md
```

</details>

## Demos

From a checkout with the [CLI and proof tools](#install-the-proof-tools)
on your path, run any of these commands. Each script introduces one bug
in a temporary copy, shows an open goal, then runs Rust on a concrete
input to confirm the error. It restores the original code and checks
that Lean replays the proof with the same contract. Append a new directory
name to keep the sources and logs.

| Demo | What goes wrong | Run from the repository root |
| --- | --- | --- |
| [Grid](https://github.com/gosuda/verificable/tree/main/demo/grid) | Growing a 2 × 3 grid to 3 × 4 adds **6** cells. Counting only the old side lengths gives 5 and misses the new corner. | `bash demo/grid/reproduce.sh` |
| [Packet](https://github.com/gosuda/verificable/tree/main/demo/packet) | Five tests pass, including 4095 and 4097. The [length check](#verify-a-specific-rule) rejects **4096**, the largest valid packet. | `bash demo/packet/reproduce.sh` |
| [Quota](https://github.com/gosuda/verificable/tree/main/demo/quota) | A stale cancellation returns `false` and preserves the total, yet releases **another reservation**. | `bash demo/quota/reproduce.sh` |
| [Partial refunds](https://github.com/gosuda/verificable/tree/main/demo/refund) | Rounding the unit price first refunds **9,999 won** on a 10,000 won order. See the [refund policy and tests](#turn-a-refund-policy-into-rust-tests). | `bash demo/refund/reproduce.sh` |

### When the balance looks right after two refunds

Two buyers each request ₩7,000 from a seller with ₩10,000. Even a broken
update can leave ₩3,000 while approving **both refunds**. The
[seller demo](https://github.com/gosuda/verificable/blob/main/demo/seller-balance/README.md) uses Lean to check the balance
rule and Rust threads to count approvals. See the
[Mutex and CAS benchmark](https://github.com/gosuda/verificable/blob/main/demo/seller-balance/README.md#benchmark) for 1 to 16 buyers.

### When a stale cancellation releases a new reservation

[A quota slot](https://github.com/gosuda/verificable/blob/main/demo/quota/quota.rs)
tracks remaining units, reserved units and a ticket generation. Reserve
three units for A, cancel A, reserve three for B, then retry A's cancellation.
The retry returns `false` and the total stays five, even though B loses its
reservation.

In the [side-by-side demo](#verificable), **Normal Tests (OFF)** on the right
check the return value and the total, then stop at **TESTS PASSED / BUG UNDETECTED**.
Only the left side, **Verificable (ON)**, continues. The proof of `Quota::cancel`
leaves a goal open. A separate Rust test confirms the defect by observing
`(5, 0, 2)` instead of `(2, 3, 2)`. We fix one line and rerun both checks.

With the same two contracts and no preconditions,
[the repaired example](https://github.com/gosuda/verificable/actions/runs/52286280464)
passes five tests and replays two proofs. Vermilion discharges 10 goals for
`try_reserve` and 13 for `cancel`. The example models sequential retries.
We edited both recordings to 32 seconds for synchronized playback. Their
duration does not measure execution speed.

[Verificable (ON)](https://github.com/gosuda/verificable/blob/2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/verificable-on.gif)
· [Normal Tests (OFF)](https://github.com/gosuda/verificable/blob/2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/verificable-off.gif)
· [Comparison cast](https://github.com/gosuda/verificable/blob/2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/comparison.cast)
· [ON cast](https://github.com/gosuda/verificable/blob/2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/verificable-on.cast)
· [OFF cast](https://github.com/gosuda/verificable/blob/2f41826cf48676cb6b28eedaf51b62e52efe866c/demo/asciinema/reservations/verificable-off.cast)

## Install the proof tools

The **minimum supported Rust version (MSRV)** for the CLI and library
is [Rust 1.89.0](https://github.com/gosuda/verificable/blob/main/Cargo.toml).
For proofs, hax also needs `nightly-2026-11-25` to extract Rust code.

**Start with the source.** Install the CLI and run `cargo verificable scan --json FILE.rs`
to see eligible targets, modes and exclusions. Scanning, registering and
previewing registration changes need neither hax nor Lean. Run
`cargo verificable doctor` to check prerequisites offline. It exits 3 with
setup instructions if a local check fails. Install just the missing
tools before running a proof.

The four tested hosts use GNU targets on Linux and MSVC on Windows.
[hax](https://pereq.dev/hax/manual/) sets the platform requirements for native proofs.

| Host | Scan and register | Run proofs and registered tests |
| --- | --- | --- |
| [Linux x86-64 GNU](https://github.com/gosuda/verificable/actions/workflows/verify.yml) | Native | Native |
| [Linux arm64 GNU](https://github.com/gosuda/verificable/actions/workflows/platforms.yml) | Native | Native |
| [macOS arm64](https://github.com/gosuda/verificable/actions/workflows/platforms.yml) | Native | Native |
| [Windows x86-64 MSVC](https://github.com/gosuda/verificable/actions/workflows/windows.yml) | Native | Linux in WSL |

On native Windows, `doctor` and proof commands exit 3 with WSL setup
instructions. Install the same CLI and proof tools inside WSL and rerun
your check or `cargo test` there. No source is automatically forwarded.

### Install the CLI

On Ubuntu, including Ubuntu in WSL, install Git, the build tools and curl.

```sh
sudo apt update
sudo apt install -y git build-essential curl
```

On macOS, use the Xcode Command Line Tools and curl.

If [rustup](https://rustup.rs/) is already on `PATH`, skip its installer.
On macOS or Linux (including WSL), run this command and follow the prompts.

```sh
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
```

On Linux and macOS, add rustup and Cargo to the current shell. Appending
missing directories preserves the order of any Cargo installations
already on `PATH`.

```sh
for _verificable_bin in "${CARGO_INSTALL_ROOT:+$CARGO_INSTALL_ROOT/bin}" \
                        "${CARGO_HOME:-$HOME/.cargo}/bin"; do
  [ -n "$_verificable_bin" ] || continue
  case ":$PATH:" in
    *":$_verificable_bin:"*) ;;
    *) export PATH="${PATH:+$PATH:}$_verificable_bin" ;;
  esac
done
unset _verificable_bin
command -v cargo
```

If this prints a system Cargo that does not support `+1.100.1`, move
your preferred Cargo directory ahead of it on `PATH`.

On native Windows x86-64, use
[WinGet](https://learn.microsoft.com/en-us/windows/package-manager/winget/)
in PowerShell to install any missing prerequisites. The Build Tools
command includes MSVC and the Windows SDK.

```powershell
winget install --id Git.Git --exact --source winget
winget install --id Microsoft.VisualStudio.2022.BuildTools --exact --source winget `
    --override "--wait --passive --norestart --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"
winget install --id Rustlang.Rustup --exact --source winget
```

If you already have Build Tools, use Visual Studio Installer to add
**Desktop development with C++** if needed. Without WinGet, install
rustup by running [`rustup-init.exe`](https://win.rustup.rs/x86_64).

On Windows, open a new PowerShell window after installing rustup.
On all platforms, install the Rust toolchain used in both examples.

```sh
rustup toolchain install 1.100.1 --profile minimal
```

This guide targets Verificable 0.4.0. If [crates.io](https://crates.io/crates/verificable)
does not list that version yet, run `cargo +1.100.1 install --locked --path .`
from the root of this checkout. For a published release, choose **one**
of the following Cargo installations.

**Official Cargo (default).** Use the Cargo that comes with Rust.

```sh
cargo +1.100.1 install --locked --version '=0.4.0' verificable
```

**[huacnlee/cargo](https://huacnlee.github.io/cargo/) fork (optional).**
With a standard rustup installation, the installer replaces rustup's
`cargo` proxy and saves it as `cargo.rustup` (`cargo.rustup.exe` on Windows).
It disables rustup's automatic self-updates. On macOS and Linux it can
also install a service that restores the fork if rustup replaces it.

If you already use the fork, skip the installer. On macOS or Linux,
install the fork with this command.

```sh
curl -fsSL https://huacnlee.github.io/cargo/install.sh | sh
```

In Windows PowerShell, use this command instead.

```powershell
irm https://huacnlee.github.io/cargo/install.ps1 | iex
```

If you installed the fork in a separate directory, keep that directory
before rustup's `bin` on `PATH`. Check that `cargo +1.100.1 --version` names
`huacnlee/cargo`, then use it to install the same Verificable release.

```sh
cargo +1.100.1 install --locked --version '=0.4.0' verificable
```

**Check the installation.** With either Cargo, `cargo verificable --version`
should print `verificable 0.4.0`. Cargo installs `cargo-verificable` and
`cargo-hax` in `$CARGO_HOME/bin` (normally `$HOME/.cargo/bin`). The shell
examples also handle `CARGO_INSTALL_ROOT`. If you use a different
[installation root](https://doc.rust-lang.org/cargo/commands/cargo-install.html#description)
with `--root` or `install.root`, add its `bin` directory to `PATH` too.
See [shell startup files](#keep-the-tools-on-path) to keep these settings.

`cargo install` installs the CLI. To use the simulation APIs in your own
tests, run `cargo add --dev 'verificable@=0.4.0'` from your package root.
Run the bundled `cargo run --example` commands from a Verificable 0.4.0
Git checkout or an unpacked source crate. The Git checkout also contains
the double-refund recording and the script that regenerates it.

[CI](https://github.com/gosuda/verificable/blob/main/.github/workflows/verify.yml)
runs the full test suite with the official Cargo and rustc 1.89.0. It builds
and installs the CLI with rustc 1.100.1 and a pinned release of the
[huacnlee/cargo](https://github.com/huacnlee/cargo) fork. Checks of the
published crate use the official Cargo 1.100.1.

### Set up hax and Lean

[elan](https://github.com/leanprover/elan) manages Lean and Lake. If
`elan` is already on `PATH`, skip its installation.

On Ubuntu, including Ubuntu in WSL, install elan with apt. This puts
`elan` in `/usr/bin`, which is normally already on `PATH`.

```sh
sudo apt install -y elan
```

On macOS or a Linux distribution other than Ubuntu, run the official
installer and add elan to the current shell's `PATH`.

```sh
curl https://elan.lean-lang.org/elan-init.sh -sSf | sh
case ":$PATH:" in
  *":${ELAN_HOME:-$HOME/.elan}/bin:"*) ;;
  *) export PATH="${PATH:+$PATH:}${ELAN_HOME:-$HOME/.elan}/bin" ;;
esac
```

To use Lean on native Windows x86-64, run this in PowerShell.

```powershell
winget install --id Lean.Elan --exact --source winget
```

Without WinGet, extract the
[elan ZIP](https://github.com/leanprover/elan/releases/latest/download/elan-x86_64-pc-windows-msvc.zip)
and run `elan-init.exe`. Open a new PowerShell window after installation.
For Verificable proofs, install elan inside WSL using the Linux
instructions above.

With `elan` on `PATH`, run these commands on Linux (including WSL) or macOS.

```sh
rustup toolchain install nightly-2026-11-25 --profile minimal --component rustc-dev,rust-src,llvm-tools,miri
elan toolchain install leanprover/lean4:v4.36.0
cargo +1.100.1 install --locked --version '=0.5.1' cargo-hax
cargo verificable doctor
```

On Ubuntu with rustup 1.27.1, run `cargo verificable doctor` as shown.
Verificable 0.2.0 added support for the toolchain override that Cargo sets.

Allow several minutes, several GB and network access on first use.
`cargo-hax` manages Charon and Aeneas for Lean. No separate Charon,
Aeneas, `hax-driver` or `hax-engine` install is needed. Lake downloads
Lean packages and Mathlib artifacts.

**Skip the hax source build.** On Linux GNU x86-64 or arm64 and macOS
arm64, you can use the same [official hax archive](https://github.com/pereq-dev/hax/releases/tag/cargo-hax-v0.5.1)
as CI. Review `ci/install-hax.sh` in a trusted Verificable checkout first.
It checks the archive's SHA-256 before extracting `cargo-hax` with `tar`
and `zstd`. From the checkout root, replace the last two lines above with
this block. Keep the CLI on your existing `PATH`.

```sh
tools=$(mktemp -d) &&
bash ci/install-hax.sh "$tools/bin" &&
export PATH="$tools/bin:$PATH" &&
cargo verificable doctor
```

This archive example installs `cargo-hax` in a temporary directory.
For a permanent install, pass a new directory to `ci/install-hax.sh`
and add that directory to `PATH` in your startup file.

### Keep the tools on PATH

If a new terminal on Linux or macOS cannot find the tools, run this in
Bash or Zsh. It appends the settings once to Bash's `~/.bashrc` or Zsh's
`~/.zshrc` (`$ZDOTDIR/.zshrc` if set). The quoted `EOF` keeps `$PATH` literal
so each new shell uses its own settings. Define any custom `CARGO_HOME`,
`CARGO_INSTALL_ROOT` or `ELAN_HOME` before the added lines.

```sh
(
  rc="$HOME/.bashrc"
  if [ -n "${ZSH_VERSION:-}" ]; then
    rc="${ZDOTDIR:-$HOME}/.zshrc"
    mkdir -p "${ZDOTDIR:-$HOME}" || exit 1
  fi
  if [ ! -f "$rc" ] || ! grep -Fxq '# Verificable tools' "$rc"; then
    cat >> "$rc" <<'EOF'

# Verificable tools
for _verificable_bin in "${CARGO_INSTALL_ROOT:+$CARGO_INSTALL_ROOT/bin}" \
                        "${CARGO_HOME:-$HOME/.cargo}/bin" \
                        "${ELAN_HOME:-$HOME/.elan}/bin"; do
  [ -d "$_verificable_bin" ] || continue
  case ":$PATH:" in
    *":$_verificable_bin:"*) ;;
    *) export PATH="${PATH:+$PATH:}$_verificable_bin" ;;
  esac
done
unset _verificable_bin
EOF
  fi
)
```

For a Bash login shell, make sure your login profile sources `~/.bashrc`.
Open a new terminal and check `command -v cargo`, `cargo verificable --version`
and, for proofs, `cargo verificable doctor`.

## Check a function in place

### Which Rust features can I verify?

`cargo verificable` proves a function with Lean. For functions outside the
proof language, `cargo verificable test` runs the code on many inputs.
A passing test is not a proof.

| Feature | Lean proof | `cargo verificable test` in 0.4.0 | Example or limit |
| --- | --- | --- | --- |
| Integer and Boolean expressions | Supported subset | Supported | A proof covers unsigned `u8`, `u16`, `u32`, `u64` and `bool`. [Packet boundaries](https://github.com/gosuda/verificable/blob/main/demo/packet/packet.rs). A test also covers signed and 128-bit integers, floats and shifts. |
| Branches | Supported subset | Supported | A proof covers comparisons, short-circuit conditions and `if/else`. [Maximum](https://github.com/gosuda/verificable/blob/main/cases/names.rs). A test also covers `match`. |
| Preconditions and postconditions | Supported subset | Supported subset | [`requires` and `ensures`](#verify-a-specific-rule) on the original Rust source. Check the restrictions for borrowed inputs below. A test runs them as Rust, so they cannot use `forall` or `exists`. |
| Function calls | Limited | Supported subset | A proof covers a single direct tail call to a same-file scalar helper. [Both functions and argument order](https://github.com/gosuda/verificable/blob/main/ci/calls.sh) are checked together. A file test can use same-file helpers and supported library operations. |
| Loops | Limited | Supported | A proof covers [one unsigned counter](https://github.com/gosuda/verificable/blob/main/ci/loops.sh) in a bounded `while`, including termination. A test runs [any loop](#test-code-that-lean-cannot-check). |
| Slices, vectors and strings | Unsupported | Supported | A test uses at most 300 elements or characters. |
| Mutable state and structs | Limited | Supported subset | [`&mut self` methods](https://github.com/gosuda/verificable/blob/main/cases/account.rs) can check the result, changed fields and preserved fields. A test builds any struct or enum of the same file that has no generic parameters. |
| References | Limited | Supported subset | A proof covers one leading scalar [`&T` or `&mut T`](https://github.com/gosuda/verificable/blob/main/cases/references.rs), with `future(x)` for the final state. A test accepts several, also to structs and slices. |
| Generics | Unsupported | Supported subset | [Select a concrete instantiation](#test-a-concrete-generic-function) such as `'id::<u8>'`. The result covers only that choice of arguments. |
| Async Rust | Unsupported | Supported subset | [Test inputs on Tokio](#test-a-tokio-function), [check overlapping and dropped calls](#test-an-async-function) with Shuttle or [control a simulation](#register-tokio-scenarios). A synchronous helper can be proved separately. |
| Unsafe Rust | Unsupported | Supported subset | A test also runs in [Miri](#test-code-that-lean-cannot-check) to find undefined behavior. It refuses raw pointer arguments and foreign functions. |
| Scoped threads and virtual networks | Unsupported | [Registered simulations](#register-deterministic-simulations) | Supply a protocol or model, or let Verificable transform a supported scoped-thread example. |
| Files and real sockets | Unsupported | Unsupported in standalone files | A registered Tokio property can use the project's dependencies. External I/O stays outside replay. |
| Whole modules and crates | Unsupported | File by file | [Test a whole project](#test-a-whole-project) with one command. It follows module declarations and compiles each file separately. |

A file containing both an unannotated async function and an eligible
synchronous function can produce a **partial** result. Only the synchronous
function is replayed. A successful scan alone proves nothing.
See [the exact restrictions](#scope-and-trust) before combining features.

Keep the file in its original location. For example, from the root of
[this checkout of bitcoin-rs](https://github.com/gosuda/bitcoin-rs/tree/9098554f5ec62c6db72dcb8cafdafacf28c2aa07)
you can run these commands without building the enclosing package.

```sh
file=crates/wire/src/handlers/tx.rs
cargo verificable scan --json "$file"
cargo verificable --function create_tx_sequence "$file"
cargo verificable --function LeaseEntry::floor crates/storage/src/pruning/lease.rs
```

`scan` reports syntax candidates, source lines, UTF-8 byte ranges, modes,
exclusions and blockers. It always says `verified: false`. It cannot
determine whether a parent module, feature or Cargo target activates the file.
Track [coverage for a specific build](https://github.com/gosuda/verificable/issues/2)
separately.
`--function` checks exactly the named function or inherent method as a
standalone item. The report maps each source name to its extracted function.

Without `--function` Verificable checks all eligible targets. If it omits
other production items, it lists them and **exits 4** after replaying the
selected proofs. Review the exclusions before choosing a narrower scope.
`--strict` requires a complete standalone file of free functions. Missing
targets, unsupported explicit contracts and mixed contract modes block a run.

For a [same-file call](https://github.com/gosuda/verificable/blob/main/cases/calls.rs)
such as `choose(y, x)`, run `cargo verificable cases/calls.rs`
from the repository root. The caller's entire body must be one direct call
using scalar parameters. The helper must have no calls, loops or `requires`. Keep
the file to free functions and an optional test module. The default command
and `verify_selected(source, None)` check both contracts and the argument
order. Selecting only the caller fails. The strict APIs still exclude calls.

To check a [borrowed scalar](https://github.com/gosuda/verificable/blob/main/cases/references.rs),
run `cargo verificable cases/references.rs`. In the contract for
`replace(x: &mut u16, next: u16)`, `*x` is the old value and `*future(x)`
is the value after the borrow ends. The proof checks both the returned
old value and the final value stored at `x`.

For an [unsigned counter loop](https://github.com/gosuda/verificable/blob/main/ci/loops.sh),
use a free function such as
`fn count(n: u8) -> u8 { let mut i = 0u8; while i < n { i += 1; } i }`.
The bound is a parameter. The initial value is a literal or the only other
parameter. Use one unsigned type throughout, one mutable counter and one
literal step, either `<` with `+=` or `>` with `-=`. Return the counter.
The generated proof checks an interval invariant, a strictly decreasing
distance to the bound, arithmetic safety and the exit condition. It keeps
the original loop and any precondition. A recognized loop can still have
open goals, for example when the step is zero.

## Try it in an empty directory

Save this as `plain.rs` and run `cargo verificable plain.rs`.

```rust
pub fn bump(x: u8) -> u8 {
    if x < 255 { x + 1 } else { x }
}
```

`mode=panic-freedom` checks all inputs. The guard prevents byte overflow.
Replace the body with `x + 1` and the proof fails. With overflow checks
enabled, the addition panics at **255**. Verificable follows the
[hax tutorial](https://pereq.dev/hax/manual/lean/tutorial/panic-freedom/)
and adds `#[hax_lib::ensures(|verificable_result| true)]` only to the
temporary copy. Your file stays unchanged.

### Check a method

Save this as `src/lib.rs` and run `cargo verificable src/lib.rs`.

```rust
pub struct Reading { pub value: u32 }
impl Reading {
    pub fn get(&self) -> u32 { self.value }
}
```

For `Reading::get` the generated Rust wrapper builds a `Reading` and calls
the original method. Lean can finish this proof during `hax_mvcgen`.
Expect `goals=0`, `closed_by=hax_mvcgen` and `replayed 1 theorem(s) vrml=unused`.

For `&mut self`, the wrapper returns the method result and every field after
the borrow ends. In a contract, `self.balance` refers to the initial field
and `future(self).balance` to the final one. See the
[Account example](https://github.com/gosuda/verificable/blob/main/cases/account.rs)
for a setter that must return the old balance, store the new value and
preserve an ID. Use `#[hax_lib::attributes]` on an impl with contracts.

### Verify a specific rule

Panic freedom alone cannot infer a rule such as accepting lengths 1 through
4096. Use [`demo/packet/packet.rs`](https://github.com/gosuda/verificable/blob/main/demo/packet/packet.rs)
or save the rule and implementation below as `packet.rs`.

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

```sh
cargo verificable packet.rs
```

`increment` must add exactly one to each byte from 0 through 254.
Returning 2 for 0 would satisfy `result > x` alone. The precondition
excludes 255 because its successor cannot fit in a `u8`.
`valid_length` accepts exactly **1 through 4096** across all `u32` inputs.

Expect `mode=contracts`, four goals for `increment`, three for `valid_length`
and a final `replayed 2 theorem(s)` line listing seven Vermilion discharges.

In a checkout, `cargo test --locked --test packet` runs the original Rust
on all 255 allowed bytes, every accepted length and the rejected lengths
0, 4097, 4098 and `u32::MAX`.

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

## Test code that Lean cannot check

Introduced in 0.2.0, `cargo verificable test` turns `requires` and `ensures`
into property-based tests for functions outside the proof language, such as
loops over slices and vectors. It needs Cargo and rustc, but not hax or Lean.
Save this as `insert.rs`.

```rust
#[hax_lib::requires(items.windows(2).all(|w| w[0] <= w[1]))]
#[hax_lib::ensures(|_| future(items).len() == items.len() + 1
    && future(items).windows(2).all(|w| w[0] <= w[1]))]
pub fn insert(items: &mut Vec<u32>, value: u32) {
    let mut i = 0;
    while i < items.len() && items[i] < value {
        i += 1;
    }
    items.insert(i, value);
}
```

```sh
cargo verificable test insert.rs
```

```text
tested insert line=1 class=loop property=contracts requires=true max_length=300 generation=filter note: requires only filters inputs. For a separate test with a custom input generator, use testing::cases::Cases::generate.
  pbt passed inputs=1000 filtered=935 exhaustive=false attempts=2214 guided=0 duplicates=279
seed=0 edition=2024 scope=file: 0 proved, 1 tested. Tested means that no tried input failed. It is not a proof
```

A `verified` function meets its contract for every input that `requires`
allows. A `tested` function only passed on the inputs that ran, so an untried
input can still fail. The command exits 6 for this result and never 0.

See [how the generator uses `requires`](#generate-inputs-from-requires)
or omit the path to [test a whole project](#test-a-whole-project).

| Class | What Lean cannot check | Required methods |
| --- | --- | --- |
| `loop` | Any loop other than the supported counter, also in a helper | `pbt` |
| `unsafe` | An `unsafe` function or block, also in a helper | `pbt`, `miri` |
| `async` | An `async fn` | `pbt`, `schedules`, `cancellation` |
| `other` | Slices, vectors, strings, shifts, signed numbers and other types or calls | `pbt` |

A function in several classes needs all applicable methods. A method marked
`not_applicable` has a reason and contributes no coverage. For example, a
[Tokio file test](#test-a-tokio-function) can run `pbt` alone. If a required
method cannot run, the function is `incomplete` and the result names it in `missing`.

`pbt` aims for 1,000 distinct inputs that satisfy `requires`. `--cases N` changes
the number. If there are at most 65,536 possible inputs, it runs all of them and
reports `exhaustive=true`. A slice, vector or string has at most 300 elements or
characters, and only about one input in fifty has more than 256. The result shows
this limit as `max_length`, and `exhaustive` stays false if the limit left an input
out. Running out of attempts before completing the boundary checks or
finding enough valid inputs leaves the test `incomplete` (exit 8).

With `property=contracts`, the test checks `ensures` or `cancel_invariant`.
A function without either has `property=panic_freedom`, and so has one with an
`ensures` that uses neither the result nor an argument, such as `|_| true`. The test
then only looks for panics, arithmetic overflow, crashes and inputs that run for
more than 10 seconds.

For a single file, use `--edition 2018`, `2021` or `2024` to match your
`Cargo.toml`. The default is 2024. The last line of the file result names the
edition that ran. The same code can behave differently across editions. For
example, before 2024 a lock guard in the condition of an `if let` lives through
the `else` branch. Proofs always read the file in the edition 2024.

Two arguments of the same type can be the same object if the function can change
them through a shared reference, as in `swap(&a, &a)` for two `&Cell<u32>`. The caller
can also keep a clone of an `Arc<T>` argument. A failing input then shows the call
under `called as`. If your callers never do this, say so in `requires`, for example
with `!std::ptr::eq(a, b)` or `Arc::strong_count(&x) == 1`.

`miri` runs 100 of these inputs again in [Miri](https://github.com/rust-lang/miri),
which detects undefined behavior that an ordinary run does not show, such as a
read past the end whose value is not used. `--miri-cases N` changes the number.
This needs the nightly from the [proof tools](#install-the-proof-tools) with the
`miri` and `rust-src` components. The command never installs them. The first run
compiles Miri's standard library from these components and keeps it in Miri's
own cache. This can take a minute, which counts toward `--timeout`, but it needs
no network. For an `unsafe fn`, write the safety conditions
in `requires`. Otherwise the test also calls the function with inputs that its
callers must not use. Inline assembly, foreign functions and other operations
that Miri does not support leave `miri` missing. Memory leaks are not reported.

The generator builds numbers, `bool`, `char`, `String`, `&str`, slices, `Vec`,
arrays, `Option`, `Result`, `Box`, `Cell`, `RefCell`, `Arc`, `Mutex`, `RwLock`,
`Condvar`, atomics, tuples of up to four values and structs and enums from the
same file. It fills private fields too, so state
a type's invariant in `requires`.

In `ensures`, `x` is the value before the call and `future(x)` the value after it.
`future` needs an argument that the caller can see change. That is a `&mut T`, or a
shared one such as `&Cell<T>`, `&Mutex<T>` or `&AtomicU8`. The `x` of such an
argument is a copy with another address, so a contract that compares it with
`ptr::eq` or counts its owners is `unsupported`.

For standalone file tests, the source must be self-contained and inputs
must be repeatable. These functions are `unsupported`:

- generic functions without concrete arguments, trait implementations and
  functions in inline modules
- functions that a macro creates, or that stand inside another function or constant
- functions that use `cfg`, arbitrary external crates, a `crate::` path or a raw
  pointer argument
- functions that use threads, files, sockets, child processes, `thread_local!` or a
  static that can change

The result lists each of them with the reason. It never skips one silently. The
check covers everything that a function and its contract reach in the file. It
follows each name to the real item, also through `use ... as`, `*` and the macros of
the file. If it cannot follow a name, the function is `unsupported` too.

A function inside another one appears as `outer::inner`. The outer function can still
be `tested`. That runs the inner one only through the outer one and ignores its
contract. The whole file then exits 8, until you move the inner function to the top
level.

Unsafe code counts wherever it stands, for example in a macro, in a default method
of a trait or in the contract. Functions without it are compiled with
`#[forbid(unsafe_code)]`, and the program does not contain the refused parts of the
standard library. If the check overlooks something, the program does not compile
and the command exits 3.

### Test a concrete generic function

Save this as `id.rs`. Choose the type at the call site and quote the
function name so the shell passes the angle brackets to the CLI.

~~~rust
#[hax_lib::ensures(|r| r == x)]
pub fn id<T: Copy + PartialEq>(x: T) -> T {
    x
}
~~~

```sh
cargo verificable test --function 'id::<u8>' id.rs
```

This checks all 256 values of `u8`. Even with `--prove` the result
is `tested` (exit 6). Use the same concrete name with `--replay TOKEN`.
For a top-level function with a type and a const parameter, use a
selection such as `'first::<u16, 4>'`. Rust checks the bounds. Use
types the generator can build, including supported primitives, `String`,
`Vec`, `Option`, `Result`, `Box`, fixed arrays and tuples of up to four
elements. Const arguments can be nonnegative integer or Boolean literals.

Without `--function`, the file test finds direct calls such as
`id::<u8>(x)` in ordinary, non-generic top-level functions in that
file. Repeated calls with the same type and const arguments give one
target. The checker skips callers with local items or conditional
compilation. It does not infer a type from `id(x)` or look inside
macros or other modules. Testing a wrapper alone checks the wrapper's
contract. Check the reported names. One `tested` instance can appear
alongside an `unsupported` call that leaves the file `incomplete`.

To register only this instance with Cargo, use
`cargo verificable init --test --function 'id::<u8>' id.rs`. Both this
selection and a file registration with discovered instances require
the 0.3.1 library or later.

### Generate inputs from `requires`

`cargo verificable test` can generate related arguments from
`#[hax_lib::requires(...)]` clauses (since 0.3.0). For example, it can
choose a nonempty slice and then pick a valid index into it. Rust still
evaluates the full predicate in source order for every candidate.

| `generation` | How the generator uses the condition |
| --- | --- |
| `direct` | The whole condition guides the draw, as in `!items.is_empty() && i < items.len()`. |
| `partial` | Add `&& items[i] > 0`. Only the first two checks guide the draw. Rust checks the element too. |
| `filter` | The sorted vector check in `insert` filters ordinary candidates. |

Check bounds before indexing or subtracting. For unsigned amounts, write
`paid >= spent && paid - spent <= 1`. Even with `--cases 1`, the CLI
probes type limits and the edges of supported ranges. A panic in
`requires` fails the test with `requires_panicked`. In the `insert` run,
2,214 attempts yielded 935 rejections, 279 duplicates and 1,000 calls.
`guided` counts attempts that used inferred rules, including rejected ones.

For a [simulation](#register-deterministic-simulations), import
`verificable::testing::cases::requires` and use
`requires!(|items: &[u8], i: usize| !items.is_empty() && i < items.len())`
in place of `Cases::any`. The macro can inspect the expression to guide
generation. A `.requires(closure)` call only filters inputs and shrink
candidates at runtime. You can use both together. Keep both predicates
deterministic and free of side effects.

<details>
<summary>What gets smaller when a case fails?</summary>

The CLI can shrink related arguments together. In a
[test of two amounts](https://github.com/gosuda/verificable/blob/v0.4.0/tests/testing/generation.rs)
that must sum to 10,000, the bug appears when the first amount reaches
2,718. The CLI found `(2718, 7282)`, rechecked the precondition and printed
[a file replay command](#fix-a-failing-input).

In the library, `Cases::check` keeps `first_failure` and can return a
separate `shrunk` recording. It simplifies generated inputs and schedule
choices within a budget, rechecks the predicate and keeps the same failure
kind. In a [model](https://github.com/gosuda/verificable/blob/v0.4.0/src/testing/cases/tests/required.rs)
where the first amount must exceed 1 to trigger the bug, it reduced
`(9999, 1)` to `(2, 9998)`. Fixed inputs stay fixed. Neither search
guarantees a minimum.

For library replay, call `Cases::accepts` to check the current predicate and
any fixed list. It cannot tell which values a custom generator could
produce. The recording's `replay_for` checks the expected input, model
identifier, choices, observations and failure. Change the identifier
when the rules change.

</details>

### Test a whole project

Run this in a Cargo workspace or package. **Only test code you trust.**
The command executes functions, including a supported `fn main()`.

```sh
cargo verificable test
```

At a workspace root, the command follows Cargo's `default-members`, even
when the root is itself a package. In a member directory or below it,
the command selects that member.

Verificable reads each package's Rust edition (2018, 2021 or 2024) and
starts at its library and binary targets, including procedural macro
libraries. It also runs [registered scenarios](#register-deterministic-simulations)
in `tests/verificable_dst.rs`. Source discovery skips other test targets,
examples, benchmarks and build scripts. Cargo can run build scripts when
it builds the scenario target.

For example, if `src/lib.rs` declares `mod part;`, the command looks for
`src/part.rs` or `src/part/mod.rs`. It follows nested declarations, including
those inside inline modules, and literal `#[path]` attributes. It skips
`#[cfg(test)]` modules. It lists missing, ambiguous, conditional or macro-generated
modules as `unsupported`. It does not expand macros or choose Cargo features.

Each file runs once, even if two targets share it. The command compiles files
separately. Functions inside inline modules and functions that need another
file, a `crate::` path or arbitrary dependencies are `unsupported`. Keep running
`cargo test` to check how the parts work together.

The command prints each path and its result, then a project summary. With
`--json` it prints one object with `scope` set to `project`. Read `path`,
`edition`, `status`, `targets` and `error` in each entry of `files`. A file
with no functions has status `empty` and no exit code. A file with only
unsupported items makes the result incomplete (8). If the whole project has
nothing to test or prove, the command exits 2.

A failing input gives exit 7 even if another file needs a proof. Read all
files if the command reports a timeout (124), a tool error (3) or an input
error (2). These take priority over a failing input. One `--timeout` covers
the whole run, including Cargo and files that have yet to start. The default
is 2700 seconds.

Give a single file to test it alone. For example, `cargo verificable test
src/lib.rs` lists `mod part` as `unsupported` and leaves `src/part.rs` out.
`--function`, `--replay`, `--keep` and `--edition` require a file. The command
accepts no directory or second path. `cargo verificable init --test` still
registers one file per package.

### Register deterministic simulations

For this example, add Verificable 0.4.0 as a direct dev-dependency in a
trusted package. Put one unconditional `verificable::dst_test!` per scenario
at the top level of `tests/verificable_dst.rs`. Give each a unique name.
The macro registers an ordinary Cargo test. Both commands discover it
without `init`.

```sh
cargo test
cargo verificable test
```

Use `Cases` to supply inputs. The two engines below explore orders for
each input. For async Rust, [register a Tokio property or a simulation](#register-tokio-scenarios)
in the same file.

| Engine | What you supply | What the simulator controls |
| --- | --- | --- |
| `model` | A model constructor and an observation function. For a [virtual network](https://github.com/gosuda/verificable/blob/v0.4.0/src/testing/network.rs), implement `Protocol`. | Logical steps, including timers, message loss, delays and duplicates. |
| `threads` | [Scoped Rust code](https://github.com/gosuda/verificable/blob/v0.4.0/src/testing/threads.rs), an input mapping and a check for each completed path. | Verificable turns supported `SeqCst` operations on one `AtomicU64` or a critical section on one `Mutex<u64>` into scheduling choices. |

The thread engine rejects unsupported code. OS scheduling, weak memory
and real sockets are outside both models. Keep Cargo's standard test
harness and declare the `verificable_dst` target explicitly if automatic
discovery is off. Project mode builds it with `--frozen`, so prepare the
lockfile and dependencies first. A file argument skips the scenarios.

If Verificable detects `huacnlee/cargo`, it uses the official Cargo installed
with the active Rust toolchain for this build only. Version `0.103.0-6` of
the fork can ignore `--target-dir`, and Verificable rejects test binaries
outside the run's private target directory.

<details>
<summary>Try a duplicate delivery and two withdrawals with seed 42</summary>

Start with an empty library. Copy [the mutex example](https://github.com/gosuda/verificable/blob/v0.4.0/examples/refund_schedule/mutex.rs)
to `tests/fixtures/withdraw.rs` and the [two complete scenarios](https://github.com/gosuda/verificable/blob/v0.4.0/skills/verificable/SKILL.md#register-simulations-with-cargo)
to `tests/verificable_dst.rs`. Here is the network registration. For each
amount, the receiver allows a lost request and rejects a second charge.

~~~rust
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
~~~

Run `cargo test -- --nocapture` to see the counts. With 32 generated inputs
per scenario, `delivery` explored 128 paths and `withdraw` explored 64.
Cargo exited 0. `cargo verificable test --json` returned `tested` (exit 6).
Both report `sampled` for the inputs. The scheduler explored every modeled
order for those inputs (`samples=0`).

To reproduce a failure, remove the `if !self.seen` guard so each delivery
adds the amount, or use [separate loads and stores](https://github.com/gosuda/verificable/blob/v0.4.0/examples/refund_schedule/split.rs)
in `withdraw.rs`. Both commands report the same replay token for each bug.

</details>

For `model` and `threads`, use `cargo verificable test --dst-replay TOKEN`
to repeat the first failing path. Omit the file, `--function`, `--seed`,
`--cases` and `--prove`.
Keep the token private. It includes the original input and decisions.
Replay checks the current precondition, choices, observations and failure.
A match exits 7. Add `--json` to see the saved seed and `reproduced=true`.
Rerun the full suite after a fix.

For all registered scenarios, use `--dst-replay` only when the report
includes a token. Verificable keeps `dst1` tokens up to 24,000 characters
and tries compressed `dst2` for larger recordings. If the recording
still exceeds the limit, the failure stands (exit 7). Look for
`replay_available=false`, `replay=null` and
`replay_unavailable="recording_too_large"` in `dst.failure`. Keep the
original test and input private. A seed alone cannot replay a path.

`details_truncated=true` means the report shortened the trace, states
or reason. Replay still checks the full record. For a JSON input or
encoded choices over 512 KiB, `input_truncated` or `choices_truncated`
marks a prefix. The report includes the full byte count and digest.

Empty, exhausted or interrupted searches fail the Cargo test and count
as `incomplete` (CLI exit 8). An engine error can give exit 3.
`--prove` adds Lean proofs for eligible functions. Simulations remain
tests. Use [`init --test`](#combine-tests-and-proofs) separately to run
a file's property tests and proofs under `cargo test`.

### Register Tokio scenarios

Suppose two replicas can reply immediately. Whichever replies first must
return the requested amount. A real Tokio property checks one winner per
input. A simulation can try both winners for that same input.

In a trusted package with an empty `src/lib.rs`, enable the `tokio` feature
on the direct dev-dependency. This feature is optional for existing `model`
and `threads` scenarios.

```toml
[dev-dependencies]
verificable = { version = "=0.4.0", features = ["tokio"] }
```

Save both properties in `tests/verificable_dst.rs`. Each receives an owned
input and can return `()` or `Result<(), String>`.

~~~rust
use verificable::testing::{cases::Cases, dst::tokio, sim};

verificable::dst_test!(live_reply, tokio, Cases::any::<u8>().seed(42), |amount| async move {
    let reply = tokio::select! {
        a = async { amount } => a,
        b = async { amount } => b,
    };
    assert_eq!(reply, amount);
});

verificable::dst_test!(sim_reply, sim, Cases::any::<u8>().seed(42), |amount| async move {
    let reply = sim::select! {
        a = async { amount } => a,
        b = async { amount } => b,
    };
    sim::observe(format!("reply {reply}"));
    assert_eq!(reply, amount);
});
~~~

```sh
cargo test --test verificable_dst -- --show-output
cargo verificable test --json
```

Both Cargo tests pass. The project command exits 6. Look at
`files[].targets[].dst`. With seed 42 both tests use 32 inputs.
`live_reply` reports zero controlled paths (`schedule_controlled=false`).
`sim_reply` tries both replies for each input and reports 64 paths
(`schedule_controlled=true`).

| Scenario | Method | `replay_mode` | What a token repeats |
| --- | --- | --- | --- |
| `live_reply` (`tokio`) | `pbt` | `input_only` | One input on a fresh current-thread Tokio runtime. The winning branch can change. |
| `sim_reply` (`sim`) | `dst` | `controlled_path` | The input and the recorded decisions, including which branch to poll first. Replay checks the events, observations and failure. |

To see a failure, change only the second branch of `sim_reply` to
`b = async { amount } => !b,` and run the commands again. Copy the
private token into `cargo verificable test --dst-replay TOKEN --json`.
The same failing path exits 7. A change to the recorded choices, observed
reply or failure invalidates this replay (exit 2).

The same command retries a `tokio` failure with the saved input.
Read `dst.replay_outcome`. A matching failure kind and message give
`same_failure`. A new failure gives `different_failure`. Both exit 7.
If the input passes this time, the outcome is `passed` and the result
is incomplete (exit 8). Rerun the full test after a fix.

Use `tokio` for operations outside the simulation, including
`tokio::sync::watch`, `tokio::sync::Barrier`, external I/O and
`#[cfg]` on `select!` branches (Tokio 1.55 or later). Enable any
additional features you need on a compatible Tokio 1.x dependency.

In a registered `tokio` property, Tokio time starts paused. Call
`tokio::time::resume()` if the test needs time to track the wall clock.
Await child tasks whose results matter. Only the outcomes your property
observes count.

Call `sim` operations explicitly and start each path with fresh state.

- Use `sim::spawn` and `sim::task::yield_now`. The scheduler chooses a
  ready task to poll or an abort to deliver. Await children whose effects
  matter before the root returns and drops unfinished tasks.
- Use `sim::time::sleep` and `sim::time::timeout`. Virtual time advances
  when nothing is ready. Tied timers can fire in different orders.
- `sim::select!` records which branch to poll first in each round.
  `biased;` fixes that start to the first branch. Keep wakeups inside
  the model, for example with `sim::sync::mpsc` or `sim::sync::oneshot`.
  Record application state with `sim::observe`.

Every poll and destructor must return. A step limit cannot stop blocking
code. The simulation does not control OS scheduling, wall time or real I/O.

From the checkout or unpacked crate, try a timeout racing a refund receipt.

```sh
cargo run --locked --features tokio --example tokio_refund
```

Without duplicate protection the retry pays 200 cents for a 100-cent
refund. The example checks this expected failure and replays it in the
simulator. It then retries the input on Tokio with duplicate protection.
The example exits 0 when these checks pass. It uses library replay.

### Test a Tokio function

For a self-contained `async fn`, start with a file test. Save this as
`echo.rs`. No registration or project dependency is needed.

~~~rust
#[hax_lib::ensures(|r| r == x)]
pub async fn echo(x: bool) -> bool {
    tokio::select! {
        a = async { x } => a,
        b = async { x } => b,
    }
}
~~~

```sh
cargo verificable test --json echo.rs
```

The CLI checks `ensures` for both Boolean inputs on real Tokio
(`tested`, exit 6). `exhaustive=true` covers the two inputs only.
`schedules` and `cancellation` are `not_applicable` with a reason.
Even if both inputs pass, the same branch could have won twice.
`--replay` retries the input. To check the branch order, use a
[registered simulation](#register-tokio-scenarios).

The CLI also uses this input test for `tokio::spawn`, `tokio::time::sleep`,
`tokio::sync::mpsc` and async functions that call a concrete generic.
It needs inputs it can generate and a self-contained function and contract.
It still rejects `tokio::fs`, even inside `select!`.

The file test uses a fresh current-thread runtime with time running for
each input. You can call `tokio::time::pause()`, `advance` and `resume`.
Pausing time does not record task order. Await spawned tasks and check
their results. A `cancel_invariant` here checks only completed calls.

An isolated file test assumes `tokio` names the pinned Tokio 1.55.1.
Project discovery can reject a conflicting Cargo alias, path or Git
dependency. To exercise your package's actual dependencies,
[register a scenario](#register-tokio-scenarios).
To run the file check under Cargo, add the
[direct dev-dependency](#run-with-cargo-test) and run
`cargo verificable init --test echo.rs`. This registers `pbt` in
`tests/verificable_tested.rs` without requiring the `tokio` feature.

### Test an async function

An `async fn` can be correct when it runs alone and still fail when another call
runs in between, or when its caller drops it at an `.await`. A dropped call
returns nothing, so `ensures` cannot describe that case. State what must still
hold in a `cancel_invariant`. Save this as `bank.rs`.

```rust
use tokio::sync::Mutex;

pub struct Bank {
    from: Mutex<u32>,
    to: Mutex<u32>,
}

fn total(bank: &Bank) -> u64 {
    let (from, to) = (bank.from.try_lock().unwrap(), bank.to.try_lock().unwrap());
    u64::from(*from) + u64::from(*to)
}

#[hax_lib::attributes]
impl Bank {
    #[hax_lib::requires(total(self) <= 1_000_000)]
    #[cfg_attr(any(), verificable::cancel_invariant(total(self) == old(total(self))))]
    pub async fn transfer(&self, amount: u32) -> bool {
        let mut from = self.from.lock().await;
        if *from < amount {
            return false;
        }
        *from -= amount;
        *self.to.lock().await += amount;
        true
    }
}
```

```sh
cargo verificable test --function Bank::transfer bank.rs
```

```text
failed Bank::transfer line=15 class=async property=contracts requires=true generation=filter note: requires only filters inputs. For a separate test with a custom input generator, use testing::cases::Cases::generate. note: every tokio lock().await can wait, although tokio only does that for a free lock when the task used up its budget.
  pbt passed inputs=1000 filtered=1300 exhaustive=false attempts=2345 guided=0 duplicates=45
  schedules passed inputs=1000 filtered=2233 exhaustive=false attempts=3977 guided=0 duplicates=0 orders=390
  cancellation failed inputs=3 filtered=1 exhaustive=false attempts=4 guided=0 duplicates=0
  failure invariant_violated method=cancellation
    amount = 1
    dropped = at wait 2
    self = Bank { from: Mutex::new(1), to: Mutex::new(0) }
    replay: cargo verificable test --function Bank::transfer --replay v1-02010000020100 -- bank.rs
seed=0 edition=2024 scope=function: 1 with a failing input
```

The money is gone if the caller drops the call while it waits for the second
lock. Taking both locks before the first change passes every method.

- `pbt` makes one call per input.
- `schedules` makes two or three calls that share the same `&T` and `Arc<T>`
  arguments. A call can get two objects of the same type in another order than the
  others. Another call can continue at every `.await`, lock and atomic
  operation, until all calls end. `inputs` only counts runs whose calls overlapped,
  and `orders` the different orders among them. It tries many orders, not all of them.
- `cancellation` first runs the calls to their end and counts how often each one
  waits. It then repeats the same order and drops at least one call at one of these
  waits, which a failure names. The others continue. `inputs` only counts runs that
  dropped an unfinished call.

Dropped calls are a sample too. `dropped_waits=600/700` means that a call waited up to
700 times and that calls were dropped at 600 of these waits. A defect at another wait
is missed, and so is one that also needs an input or an order that did not run there.
If the first number is smaller, raise `--cases` to a few times the number of waits. Then
use another `--seed` for other inputs, orders and waits. `exhaustive=true` for `pbt`
only means that one call ran with every possible argument. `schedules` and
`cancellation` never report it.

In `ensures`, a shared argument has the value from the moment when this call
started. `future(x)` is the current one, which other calls can have changed too.
Read a tokio `Mutex` in a contract with `try_lock().unwrap()`. If another call holds
a lock that `ensures` reads, nobody can tell whether it holds. Such a run counts as
`unchecked` and not as one of the `inputs`. A contract that panics for any other
reason is a failure.

Compiling your project ignores `cancel_invariant`, because `any()` is never true.
Write it in exactly this form. Any other `cfg_attr` on a tested function is
refused, and so is an invariant that uses no `&T`, `&mut T` or `Arc<T>` argument. A name stands
for the state after every call ended or was dropped, and `old(...)` for the state
before the first call. The invariant is checked for all three methods.
`requires` must hold before the first call. If it no longer holds when a later
call is about to begin, that call does not start.

If a call can be dropped midway and there is no invariant, `cancellation` is
`missing` and the function `incomplete`. A method is `not_applicable`, with the
reason, if the function has no `.await` that can wait or no argument that
other calls or a later caller can see.

Keep the ordinary types in your project. For overlapping and dropped calls,
the Shuttle test program replaces these operations with versions that can
switch between calls.

- `Mutex`, `RwLock`, `Condvar` and `atomic` from `std::sync`
- `tokio::sync::Mutex` and `tokio::task::yield_now`

Other supported Tokio operations, including `tokio::select!`, use
[input tests on Tokio](#test-a-tokio-function). Standalone tests still
reject `std::thread`, `thread_local!` and types from `std::sync` such as
`mpsc`, `Barrier` and `OnceLock`. The Shuttle checks also exclude timed
`Condvar` waits and `extern crate`.

The replacements come from [shuttle](https://github.com/awslabs/shuttle) 0.9.12.
The first Shuttle test can download it and its dependencies with pinned
checksums. If that fails, `schedules` and `cancellation` are `missing`.

These limits remain. The line of the function shows most of them as a `note` when
they apply.

- Weaker memory orderings are tested as `SeqCst`, so a defect that only a weaker
  ordering allows is not found.
- Every `lock().await` of a tokio `Mutex` can wait, even if the lock is free. Real
  tokio does that only when the task used up its
  [budget](https://docs.rs/tokio/latest/tokio/task/coop/index.html), so a failure
  can need a busy task. Waiting calls get the lock in the same order as in tokio.
- If the future is `Send`, another call can also continue between two `.await`s, as
  on several threads. A runtime with one thread does not produce these orders.
  If the future is not `Send`, calls only switch at an `.await`.
- Only one call of a synchronous function runs at a time. If it uses shared atomics
  or locks, races between threads are not tested. An `async fn` that calls it is.
- `compare_exchange_weak` only fails when the value differs, and `Condvar::wait` only
  returns after a notification. Real ones can do both for no reason.
- Only calls of the same function overlap. To overlap different methods, test an
  `async fn` with an enum argument that chooses which one to call.
- Two `Arc`s, locks or cells inside one argument are always different objects.

### Fix a failing input

For a file test, a failure prints an input and a command to retry it with
`--replay`. Shuttle repeats the order of calls and any dropped calls.
Real Tokio repeats only the input. The CLI retries the failure in a new
process. `reproduced=false` means it could not confirm the same kind of
failure on that input. The original failure still counts.
[Registered scenarios](#register-deterministic-simulations) use `--dst-replay`.
The `failure` line names the part that went wrong.

- `ensures_violated`: the result does not satisfy `ensures`.
- `function_panicked`: the function panicked or an operation overflowed.
- `requires_panicked`: `requires` panicked, so the function did not run.
- `ensures_panicked`: `ensures` panicked after the function returned.
- `invariant_violated`: a registered scenario failed its check, or
  `cancel_invariant` does not hold after the calls ended or were dropped.
- `invariant_panicked`: `cancel_invariant` panicked.
- `deadlock`: every call that is left waits forever, or a call waits for a lock
  that it holds itself.
- `undefined_behavior`: Miri or a check in the standard library found undefined
  behavior. Some of Miri's rules for references are experimental. The message
  says when such a rule applies.
- `crashed`: the process ended, for example because the stack overflowed. The
  program can use about 4 GiB of memory. A larger request fails as if the computer
  had no more.
- `timed_out`: this input ran for more than 10 seconds.

For a file test, fix the function or a contract that conflicts with the
requirements. Run the printed command. A passing replay still exits 8
because it covers one input. Rerun the test without `--replay`.
File replay reuses the saved generator choices and checks `requires`
again. Changing argument types can change the input those choices produce.

`--seed N` selects other inputs, orders and dropped calls. File tests
default to seed 0. Try a new seed in CI, such as `--seed "$GITHUB_RUN_ID"`.
For registered scenarios, `--seed` overrides each seed and `--cases`
overrides the generated count. Fixed lists stay intact.

### Combine tests and proofs

By default a function that Lean can check is listed as `proof_required`
and the command exits 8. Add `--prove` to prove these functions
after the required tests in their file pass, or select one function with
`--function NAME` and a file path. If a required test is incomplete,
proofs in that file stay `proof_required`. Read the test's reason first.

For a separate experiment on one function, use
`cargo verificable test --pbt --function NAME FILE.rs`. This explicitly
samples even a proof candidate. Passing the inputs gives exit 6 and
leaves `verified=false`. It cannot satisfy a proof requirement or be
combined with `--prove`.

With `--prove` a file can mix contracts that Lean checks with contracts
that it cannot.
`cargo verificable FILE.rs` refuses such a file.

When selecting proof targets in a mixed file, Verificable can omit
functions covered only by tests. It checks that the targets and their
source bytes are unchanged and builds the [source model](#how-lean-checks-the-translation)
from the original file. `test --prove --json` reports per-target statuses
without the [direct proof's theorem list](#inspect-the-proof-evidence).
If proof work started with `test --prove --keep NEW_DIR FILE.rs`, look
in `NEW_DIR/proof/` when file tests ran first, otherwise in `NEW_DIR/`.

`cargo verificable init --test` registers `tests/verificable_tested.rs`. That test
runs the property-based tests and the proofs together and fails if a contract, a
signature, a required method or the list of functions changes. It asks Cargo for
the edition of your package each time it runs. It also fails if a
function, type, constant, macro or import that a contract uses changes, because the
contract can then mean something else. It accepts
functions that were only tested, so read its output to see which ones are proved.

`--json` prints one result. Each target has `status`, `classes`, `methods`,
`missing`, `failure`, `max_length`, `generation` and `notes`. A method has
`inputs`, `filtered`, `unchecked`, `exhaustive`, `orders`, `waits` and
`dropped_waits`. A failure's `order` names the call at each step. Each
file has an `edition`. Only a proof of every selected target sets `verified`.
`file_verified` also requires the entire file with no excluded production
items. Selecting one function leaves `file_verified=false`.

For simulations, read `files[].targets[].dst`. When `seed_scope` is
`default`, the project seed can differ from each scenario's `dst.seed`.
With `requires!`, `dst.attempts` counts draws and `dst.probes` counts
separate boundary checks. Probes start no paths. The method's `attempts`
includes both on a fresh run. Replay uses the recorded input directly.

**The test runs your code.** Only test files that you trust, because this is not
a sandbox. A standalone file test receives a private directory for `HOME`
and temporary files. It inherits no environment variables except
`SystemRoot` on Windows. It
shares the time limit and the process cleanup of the proof commands. Cargo builds
it with [the same isolation](#what-a-run-takes-from-your-setup) as a proof, so your
Cargo settings cannot replace a package or turn overflow checks off.

## Generalize an existing Rust test

Turn an example into a property test while keeping the original regression.
In a library named `shop`, put
`pub fn refund(paid: u8, requested: u8) -> u8 { paid.min(requested) }`
in `src/lib.rs`. Save this test as `tests/refund.rs`.

~~~rust
use shop::refund;

#[test]
fn capped() {
    let paid = 10u8;
    let requested = 12u8;
    let amount = refund(paid, requested);
    assert_eq!(amount, 10);
    assert!(amount <= paid);
}
~~~

The first assertion protects the example. The second gives a rule for
other inputs, `refund(paid, requested) <= paid`. Check that you intend
that rule to hold for every pair.

Preview the proposals without running or editing tests. The first two
commands inspect the same unit and integration tests. The third selects
the Cargo integration target `refund`, including every test in that target.

```sh
cargo verificable generalize
cargo verificable generalize --all-tests
cargo verificable generalize --test refund
```

- `convert` proposes a property from an explicit input/output relation,
  an independent `hax_lib::ensures` clause or a supported byte round trip.
- `suggest` asks for a rule. A fixed answer such as
  `assert_eq!(refund(7, 9), 7)` alone supplies none.
- `hold` calls for review. Item macros, custom derives and `cfg_attr` can
  introduce names in a module or its children. Built-in derives such as
  `Debug` are fine when no import or declaration could shadow them.

For scalars, the rule can compare both bounds with `&&`, swap inputs
of the same type, or check `decode(encode(x)) == x`. A synchronous
`Result<(), E>` test must end with an unambiguous `Ok(())`. Verificable
holds early returns and `?` because they can bypass generated cases.
When examples show both `Ok` and `Err`, specify which inputs should
succeed and which error to expect on the others.

For a large project, run `cargo verificable generalize --json`. Each entry
in `targets` lists the package, Cargo target, test locations, actions,
proposals and reasons. Its `exclusions` list covers modules that need
review. The report includes targets with no discovered tests.
Within a target, repeated loads of a test at the same source location
count once. A pair of opposite feature gates can point to the same
module. More complex configurations can still require review.

| JSON field | What it counts |
| --- | --- |
| `summary.discovered` | Test rows across selected targets, including tests left alone. |
| `summary.actions.convert` | Proposed conversions, including any that could not be installed. |
| `summary.module_holds` | Module diagnostics, separate from individual test decisions. |
| `summary.applied` | Conversions installed after successful validation. |
| `summary.validated_tests` | Original and generated tests confirmed for those changes. |

Add `--json` to either edit command to see `changed_files` and the exact
`rerun` commands. A preview has zero applied conversions. If validation
fails, inspect `error` and the Cargo output on stderr. No mode proves a
property.

An existing byte round trip can also supply a rule. For example, a test
might iterate over a literal table of byte slices and check
`assert_eq!(decode(&encode(input)), Ok(input.to_vec()))`. For supported
local codecs, Verificable keeps the length and all but one byte fixed.
It tries every value from 0 through 255 at each position. Samples of
lengths 1 and 2 give 768 attempts, including repeats. The original test
still checks any empty sample. A table with no byte positions or more
than 256 positions stays for review. The sweep cannot rule out errors
that require several bytes to change together.

Verificable checks for shared files across all workspace targets. It
follows item-level `include!` paths built from string literals, `concat!`
and `env!("CARGO_MANIFEST_DIR")`. A simple `macro_rules!` defined earlier
in the same module can supply a single literal path without arguments.
An unresolved `include!` path holds edits in other workspace packages.
A final literal such as `"/checks.rs"` in `concat!` narrows that hold to
matching filenames, ignoring ASCII case.

Verificable also follows visible `macro_rules!` calls that emit
`include!`, including simple paths passed through a helper. It does
not execute macros to discover files. Check procedural macros, external
re-exports and computed names by hand. If a test is shared, move it
to a file used by one target before running either edit command.

Verificable holds tests in shared files and edits that would change the
production exclusions pinned by `init`. If `--write` would change those
exclusions, `--replace` may still preserve them.

Both `suggest` and `hold` leave the originals unchanged and unverified.
`No changes needed.` and exit 0 only tell you the command finished
without edits.

In a trusted project, choose **one** of these commands after review.
Both run the affected Cargo tests offline in a temporary copy before
updating files. Build scripts, macros and tests can execute code.

| Command | Effect on `capped` |
| --- | --- |
| `cargo verificable generalize --all-tests --write` | Keeps `capped` and adds `verificable_generalized_capped` in the same module. |
| `cargo verificable generalize --all-tests --replace` | Keeps the name `capped` and runs both original assertions before the generated cases. |

Changes require `--all-tests`. The CLI rejects `--test refund --write`.
If you already used `--write`, `--replace` can fold the generated test
back into `capped`. Look for `action=merge proposal=merge into capped`.
After `--replace`, run `cargo test --test refund -- --exact capped`.
It checks the original example, every pair from 0 through 15, then
boundary values and generated pairs with seed 0.

The current generator avoids integer `as` casts. A matching test added
by 0.3.1 stays untouched on `--write`. To migrate it in place, review
the proposed merge with `--replace`. A conflict stops the entire edit.
New combined tests also record a digest of the test body. If you edit
the original examples or generated cases after combining them, review
both parts together. Older combined tests lack that check.

Returning zero for every refund fails the original assertion for 10.
Returning 1 only when `paid == 0` passes that example but fails at
`seed=0 input=(0, 0)`.

## Mutation testing

Does a passing test distinguish a correct answer from a plausible mistake?
In a scratch Cargo library, put this example in `src/lib.rs`.

~~~rust
pub fn cap(input: u8) -> u8 {
    input.min(1)
}

#[test]
fn caps_two() {
    let input = 2u8;
    let amount = cap(input);
    assert_eq!(amount, 1);
    assert!(amount <= input);
}
~~~

Returning `1` for every input passes `caps_two`. It breaks the rule
`cap(input) <= input` at zero. Use [cargo-mutants](https://mutants.rs/)
to list possible changes, then measure which ones the tests catch. Only
`mutate` needs this optional tool. Run from a trusted project root with
dependencies already cached. Cargo, build scripts and tests can run code
with your permissions. Temporary copies do not provide OS isolation.

```sh
cargo install cargo-mutants --version '=27.1.0' --locked
cargo verificable mutate --list --file src/lib.rs
cargo verificable mutate --lib --json > ../before.json
```

The last command exits 7. Changing the result to `0` fails the example.
Changing it to `1` goes undetected. Review the proposed property in the
scratch library, add the test and compare the same implementation edits.

```sh
cargo verificable generalize --json
cargo verificable generalize --all-tests --write
cargo verificable mutate --lib --compare ../before.json --json
```

Both changes now fail tests. `comparison.newly_caught` names the one
previously missed ID. `no_longer_caught` tracks regressions. IDs use the
package, file, enclosing implementation including its contract, relative
edit location and replacement. An unrelated test can move the function
without changing the ID. Use the same Cargo scope for both runs. Check
`comparable`, `before_only` and `current_only` before drawing conclusions.

- Preview with `--list`. Narrow the implementation with `--file GLOB`,
  `--package NAME` or `--workspace`. Run one ID with `--id ID` or take
  the first N with `--limit N`. The default runs all eligible edits.
  `--in-diff FILE` selects edits on added or changed lines in a Git diff.
  When only tests changed, select the implementation with `--file`.
- By default Cargo runs ordinary tests and any registered property and
  simulation tests in scope. `--lib` runs library tests alone. Use
  `--test NAME` to select a Cargo integration target. Each command runs
  offline with a separate source copy and uses the existing lockfile
  when present. `--timeout SECONDS` bounds each command, default 120.
- Verificable checks source spans and changes one supported implementation
  site per copy. It excludes test bodies, contracts, generated registrations
  and sites it cannot resolve. Review `skipped` in the JSON. Keep projects
  self-contained. Symlinks and special files can prevent copying.
- The original must pass twice. A runnable mutation must repeat the
  same test inventory and failures. `summary.score` is `caught / (caught +
  missed)`, or `null` without a repeatable result. Inspect `unviable`
  (did not compile), `unstable`, `timeout`, `error` and `not_run` separately.
  A survivor may be equivalent to the original for all allowed inputs.
- Add `--pbt` or `--lean` for separate checks on supported standalone
  functions. Each requires its own passing baseline. PBT looks for a
  reproduced counterexample. Lean rechecks the original contract against
  the edited body. Open goals are `unproven`. Neither changes the Cargo
  score. No mutation report verifies a function.

Exit 0 means a listing or a completed run with every selected mutation
caught. A survivor gives 7. An empty or incomplete run, including a
mutation that cannot compile, gives 8. Invalid arguments give 2,
a tool error gives 3 and a timeout gives
124. Check the JSON for partial results. In this repository the advisory
[PR report](https://github.com/gosuda/verificable/blob/v0.4.0/.github/workflows/mutation.yml)
samples at most five changes to library lines. It does not gate a merge.

## Fault injection

A timeout can arrive after a write succeeded. If the caller retries,
checking only the second receipt can miss a double payment. Wrap the
operation in a local test store and check the total too.

~~~rust
use verificable::testing::fault::{Action, Error, Plan};

#[test]
fn a_lost_receipt_does_not_double_the_refund() {
    let plan = Plan::new().on("refund.save", 1, Action::LoseResponse);
    let mut faults = plan.injector().unwrap();
    let mut receipts = std::collections::BTreeMap::new();
    let mut paid = 0u32;
    let mut save = || {
        let receipt = receipts.entry(7).or_insert_with(|| {
            paid += 100;
            paid
        });
        Ok::<_, &str>(*receipt)
    };
    assert_eq!(faults.call("refund.save", &mut save), Err(Error::ResponseLost));
    assert_eq!(faults.call("refund.save", save), Ok(100));
    faults.finish().unwrap();
    assert_eq!(paid, 100);
}
~~~

Calls at each point count from one. `Action::Fail` skips the operation.
`Action::PartialWrite(n)` uses `faults.write` to write a nonempty strict
prefix of the buffer. `Action::LoseResponse` runs the operation and drops
a successful reply. A real error remains `Error::Operation`. Use
`call_async` for futures. Inspect `trace()` and require `finish()` on every
path so an unused rule or unfinished call cannot silently pass.

From a Verificable checkout, run the normal and broken stores together.

```sh
cargo run --locked --features tokio --example fault_refund
```

The [example](https://github.com/gosuda/verificable/blob/v0.4.0/examples/fault_refund.rs)
pays 100 cents once for ID 7 with deduplication and 200 without it.
Include the plan in `Cases` and create a fresh injector on each path.
Real Tokio uses `plan.injector()` and retries the input and plan only.
In a controlled simulation, `plan.sim_injector()` records the plan,
attempts and outcomes. Record application state with `sim::observe` too.
For registered scenarios, use the printed `--dst-replay` command.
Only the controlled path checks exact schedule and observation replay.

## Run with cargo test

For [`dst_test!` scenarios](#register-deterministic-simulations), Cargo
discovers the tests directly. For a proof or property test of a source file,
register `src/lib.rs` once from the package root and commit the generated
test. Use a direct, non-optional dependency named `verificable`. With the
0.4.0 CLI, existing proof tests from `init` still work with library
version 0.1.2 or later and existing property tests from `init --test`
with 0.2.0 or later. Cargo runs the resolved library. Source correspondence,
concrete generics and Tokio properties need library version 0.3.1 or
later, even with a newer CLI.
Installing the CLI or adding the dependency alone leaves your tests unchanged.

If your package compiles `#[hax_lib::…]` attributes in a normal build, run
`cargo add 'hax-lib@=0.5.1'` to add a regular dependency. Unannotated Rust
and standalone files read only as text need no `hax-lib` in your manifest.

```sh
cargo add --dev 'verificable@=0.4.0'
cargo verificable init
cargo test --test verificable -- --list
cargo test
cargo test --test verificable -- --nocapture
```

Expect exactly one `verify_source: test`. To register a different input,
replace the `init` command with `cargo verificable init packet.rs` or
`cargo verificable init --function Reading::get src/lib.rs`.
`init` creates `tests/verificable.rs` with a `#[test]`. If `autotests = false`
it also adds a missing `[[test]]` entry. Repeating the same registration
keeps a single test. Conflicting targets and user-written tests are preserved.

The test reads the file on every run. It checks the target names, modes,
scope and which targets had `requires`. A missing function, a lost contract,
a new precondition on an unconditional target or a drop from file to partial
coverage fails the test. A fresh standalone check can switch to panic freedom
if you delete every contract. A registered contract test rejects that edit.
A partial registration tracks the kinds, names and
counts of excluded production items. It can grow to full coverage if the
target set stays the same. Adding or removing a target requires review and
registration. `--function` stays focused on the named target.

### What guards a contract change?

| Change | With a 0.4.0 proof registration | Independent [CI check](#protect-contracts-in-github-actions) |
| --- | --- | --- |
| Only the body changes | `cargo test` runs the proof again. | Replay the reviewed contract on the proposed body. |
| `requires` or `ensures` changes or disappears | The registered test warns and fails before invoking Lean. | Report the changed clause and require review. |
| The implementation, contract and registration change together | The updated test can pass. | Compare against the base commit and rerun its independent examples. |
| The registration is deleted | Cargo may stop running the proof. | Fail the check for a missing required file. |

A warm cache cannot restore a removed contract. The registration lives in
`tests/verificable.rs`. The cache stores dependencies, while each proof
uses fresh source. `update-reduced --apply` changes the local registration
and never grants CI approval.

### Review a registration warning

The test generated by `init` pins the exact attributes and signature
through the opening brace, including comments and whitespace. A contract
edit fails `cargo test` with a warning naming the file, function and changed
`requires` or `ensures` clause. The comparison cannot decide semantic equivalence.

Use a consistent Git line-ending policy for Rust source files across
platforms. Line endings in pinned source headers count as edits.
Verificable preserves uniform LF or CRLF in the generated test.

Run `cargo verificable update-reduced` from the package root to preview
the change without writing. Check the old and new rules against callers
and independent tests. Restore unintended edits. Only after explicit
approval of the reviewed changes, run the following commands.

```sh
cargo verificable update-reduced --apply
git diff -- tests/verificable.rs
cargo test
```

If code, contract and registration [change together](https://github.com/gosuda/verificable/issues/1),
[compare the proposed change](#compare-a-proposed-change) with a reviewed revision.
The generated test only knows its current pins.
Never refresh a registration just to clear a failure. With changes to apply,
`--apply` saves the previous test as `tests/verificable.rs.*.bak` and updates
only the generated test. Keep the backup private until review is complete.
Both commands refuse to drop targets or contracts, narrow an unconditional
target with `requires` or add production exclusions to automatic selection.
Neither command runs a proof. See [upgrade instructions](#upgrade-to-040)
for older tests.

Cargo runs existing unit tests only for files compiled into a test target.
Pointing `init` at a standalone file reads its text without registering its
internal tests. CI needs the same proof prerequisites as your workstation.

### Upgrade to 0.4.0

[Install the 0.4.0 CLI](#install-the-cli). Update the direct dependency
to allow 0.4.0 in its existing manifest section. Run
`cargo update -p verificable --precise 0.4.0` if needed. Check
`cargo verificable --version` and `cargo tree --locked -i verificable`.
If a version range also permits an older release, `init` needs a lockfile
that selects a compatible version. It never updates the lockfile for you.

Keep existing proof registrations from 0.1.2 or later and property-based
test registrations from 0.2.0. They already pin contract headers.
Tests generated by 0.1.0 still use the original
whole-file APIs, and registrations from 0.1.1 keep their scope checks.
To add header checks to those older tests, re-register once after review.
Check the manifest and the test's history first. Leave hand-written tests,
customized files and custom `[[test]]` paths alone. Move only the old, unmodified
generated `tests/verificable.rs` to a fresh backup outside the package.
Run `init` with the same path and function selection, compare the new file
with the backup, confirm one `verify_source` in the test list and rerun
`cargo test`. Keep the backup until the changes pass review.

### Test this checkout without installing Verificable

With the [proof tools](#install-the-proof-tools) on `PATH`, run
`bash ci/bootstrap.sh` at the root of a trusted Verificable checkout.
It builds the local CLI, runs `doctor`, checks the existing registration for
[`src/proof/evidence.rs`](https://github.com/gosuda/verificable/blob/main/src/proof/evidence.rs)
with `init` and `update-reduced`, then runs the full Cargo suite. This
package uses its own library directly. Other packages need a direct dependency.

To set up missing tools, review `ci/bootstrap.sh` and `ci/install-hax.sh`
first. With rustup, elan, a C toolchain, Git, curl, tar and zstd available,
run `bash ci/bootstrap.sh --install-tools`. It installs missing Rust and
Lean toolchains and nightly components, then uses a temporary `cargo-hax`.
The toolchains stay installed after the script exits.

On supported Linux GNU and macOS hosts, look for `complete_records` (8 goals),
`accumulate_goals` (4) and `complete_trace` (5), then `replayed 3 theorem(s)`.
On native Windows, `cargo test --locked` runs `registration_requires_wsl`
to check the registration and WSL diagnostic. Run the script in Linux
under WSL for proofs. External registered tests still fail without a proof.

### Compare a proposed change

Take `OLD.rs` from a protected, independently reviewed revision and record
its commit SHA. Keep that file and your independent examples outside the
proposed change. Use `NEW.rs` for the proposed source.

`cargo verificable compare --baseline OLD.rs [--json] [--recheck] [--function NAME] NEW.rs`
checks the two files. For the reservation example, compare all targets first,
then check whether the new implementation still honors the old rule for one method.

```sh
cargo verificable compare --baseline OLD.rs --json NEW.rs
cargo verificable compare --baseline OLD.rs --json --recheck --function Quota::try_reserve NEW.rs
```

The first command needs no hax or Lean. It can return 0 for a body-only
edit that introduces a bug. Changes to signatures, `requires`, `ensures`
(including state guarantees), targets or coverage require independent
review (5). Inspect `changes`, `baseline_scope` and `current_scope`.
`implication: "unknown"` means the comparison cannot tell whether one
contract implies the other.

`--recheck` asks Lean to prove the earlier contracts on the current bodies.
The source for this check combines the baseline declarations with the
selected new bodies. Its JSON lists `recheck.theorems[].correspondence`.
Changes to targets, signatures, types or coverage can prevent a recheck.
Check `recheck.status` and `recheck.replayed` separately from `review_required`.
Even a successful replay can leave a change pending review. An open goal
(1), tool failure (3) or timeout (124) leaves the proof incomplete. Verify
the proposed contracts separately. Neither local approval nor
`update-reduced --apply` grants CI approval.

## Use the library

Run `cargo add verificable@=0.4.0`, put `packet.rs` in the application root
and use this `src/main.rs`. The library runs the same external tools.

```rust
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let source = std::fs::read_to_string("packet.rs")?;
    let report = verificable::verify_contracts(&source)?;
    for theorem in report.theorems {
        println!("{}: {} goals, {:?}", theorem.name, theorem.conditions, theorem.axioms);
    }
    Ok(())
}
```

`verify_contracts` requires a postcondition on every function. `verify`
accepts a wholly unannotated file too. Both retain the strict whole-file
rules. For mixed source files use `scan(&source, None)`, `plan` and
`verify_selected(&source, Some("Reading::get"))`. Inspect
`SelectionReport.scan.scope` and `.excluded` even when verification returns
`Ok`. `verify_pinned` checks only the name and mode plan. It rejects new
assumptions on panic-freedom checks, but has no history of file scope or
contract preconditions. `verify_pinned_scope` checks both before a proof.
`Scan::validate_pinned_scope` runs the same preflight without proof tools.
It does not compare individual clauses. The generated test also calls
`Scan::registered_header_changes` with the same source bytes and separately
checks the exclusions for partial registrations.

## Read the result

For CI, require exit 0 from a proof command, a
`verified subject.<name>.spec.proof` per expected target and the matching
`replayed` count. Require `mode=contracts` for functional guarantees.
`scan`, `doctor`, `init`, `generalize`, `update-reduced`, help, version and
skill export never prove code. Only `compare --recheck` attempts proofs
during comparison.

Use `cargo verificable --json packet.rs` for a single JSON result on stdout.
Check the process status against `exit_code`, then inspect `scope`, `targets`,
`excluded`, `theorems`, `rungs` and `replayed`. Only exit 0 sets `verified`.
An explicit `--function` checks one target and leaves `file_verified` false.
On `partial` (4), both flags are false and the result lists the proofs that
did replay. On `open_goals` (1), `replayed` is zero. Keep the exit status
when capturing output. A scan uses its own format and never proves a target.

| Exit | Meaning |
| --- | --- |
| 0 | Verification passed proof, audit and replay. A comparison alone found no change requiring review |
| 1 | Vermilion left a goal open |
| 2 | Invalid invocation, unreadable file, unsupported input or blocked selection |
| 3 | Tool, compilation, workspace or evidence failure |
| 4 | Automatic selection proved only part of the file. Review exclusions |
| 5 | Comparison requires independent review, even if the earlier contract replayed |
| 6 | Every selected target was proved or tested, and at least one was only tested |
| 7 | A test found a failing input, a simulation found a failing path, or a file test input ran for more than 10 seconds |
| 8 | A required test or simulation is incomplete, or a function is unsupported or still needs a proof |
| 124 | The time limit of the whole run ended. One slow test input is a failure instead |

Use `-` for stdin, `-- -case.rs` for a path starting with a dash and
`--verbose` for stages. `--timeout SECONDS` changes the 2700-second budget
for commands and lock waits. Use `Verifier` to set timeouts and verbosity in Rust.

### Inspect the proof evidence

From the [0.4.0 checkout](https://github.com/gosuda/verificable/tree/v0.4.0)
with the proof tools installed, choose a new directory under an existing
private parent. Keep the source and logs private. Early rejection can
precede directory creation.

```sh
cargo verificable --version
cargo verificable --json --keep "$HOME/account-proof" cases/account.rs
```

Expect `verificable 0.4.0` and `"replayed": 3` for the three `Account`
methods. This count tracks contract theorems. Match each Rust name in
`theorems[].target` to `targets[].name` to find its `extracted` wrapper.

Direct proofs, including `--function` and `--strict`, print
`correspondence=proved` in text mode. In JSON, `theorems[].correspondence`
names the supporting proofs for `body`, `pre`, `post`, `spec` and `layout`.
Only `Account::increment` has a precondition, so the other two methods
have `"pre": null`. Free functions have `"layout": null`.

In `$HOME/account-proof/`, compare `selection.json` and the prepared
`src/lib.rs` with the original `cases/account.rs`. Strict runs omit
`selection.json`. Open `proofs/lean/Correspondence.lean` for the source
model and equalities. In that same Lean directory, see
`Subject/Extraction/Funs.lean` and `Subject/Extraction/Specs.lean` for
the extracted definitions, `VerificableProof.lean` for the contracts
and `Check.lean` for the audits. The logs are at the kept directory's root.

| Log | What to look for |
| --- | --- |
| `hax.log`, `extract.log` | Tool version and extraction diagnostics |
| `correspondence.log` | `VERIFICABLE RELATED` for each body, explicit precondition and postcondition |
| `prove.log`, `audit.log` | Goals and tactics, then `VERIFICABLE CHECKED`, `VERIFICABLE SPEC` and `VERIFICABLE CORRESPONDENCE` for each target |
| `correspondence-replay.log` | `replaying Correspondence` for the source equalities |
| `spec-replay.log` | `replaying Check` for the meaning of each extracted `.spec` |
| `replay.log` | `replaying VerificableProof` for the contract proofs |

### Check the assumptions

`scan --json` includes a `precondition` per target. Before running Lean,
Verificable checks that each `requires` has a satisfying input and its
arithmetic is defined whenever evaluated. Verificable blocks both
impossible and unresolved conditions in the CLI, registration and proof APIs.

- `absent` means the check has no explicit input assumption.
- `witness` lists satisfying scalar values in declaration order. For a
  flattened method, `verificable_field0` is the first field. A whole-receiver
  getter lists scalar fields such as `verificable_self.value`. Its enum
  fields can take any value because the condition cannot reference them.
- `impossible` blocks the run with exit 2. For instance, no `u8` exceeds 255.
- `panics` also exits 2. Evaluating the condition overflows or divides by zero
  for the input in `panics_on`. For example, `x + 1 > 0` holds at zero but
  overflows for `u8::MAX`. `satisfiable` says whether another input satisfies
  the condition. It is `false` if none does and `null` if the bounded search
  could not tell.
- `unknown` exits 2 as well. The bounded analysis reached no verdict. A search
  limit can also block a valid condition. Inspect the reason and review the
  rule with its callers before changing the contract.

A successful `--json` result repeats the `precondition` next to each entry in
`theorems`. Text output prints it on every `verified` line.

A witness shows one input. It cannot justify excluding a boundary case the
caller expects to work. These diagnostics do not prove existence in Lean.

## Reuse dependencies

Verificable caches Lake packages and Vermilion build outputs under
`$XDG_CACHE_HOME/verificable` or `~/.cache/verificable`. It separates builds
by OS, architecture, Aeneas CI mode, Lean and hax revisions, Lake manifest
and tactic sources. Lake checks build traces on every run. A file lock
protects shared builds through replay.

Verificable checks a local record for all 12 Vermilion objects before reuse.
If the record or a tactic object is missing or damaged, it rebuilds the
tactics privately and leaves the suspect cache intact. This detects accidental
damage. It cannot authenticate an untrusted cache.

The shared cache holds dependencies only. It never stores your Rust input,
source model, proofs, verdicts or logs. Every run creates a fresh Rust crate,
extraction, source model, proofs and audit, then replays successful proofs.
Verificable disables Lake's external artifact store for its child processes.
Use trusted local caches and treat shared links in retained directories as
read-only. On Unix a private process group and a pipe monitor the verifier
during Lake commands. A detached worker that closes its lock can outlive
an interruption. **Never delete the lock file.** Check that prior builds
have stopped, set `XDG_CACHE_HOME` to a new absolute directory or run with
`--no-cache`. The library equivalent is `Verifier::reuse_dependencies = false`.
Cargo, hax, elan and Mathlib also maintain their own caches.
See [setup and repeat verification costs](https://github.com/gosuda/verificable/issues/7)
for measurements and remaining work.

Verificable isolates Cargo build outputs, requests checked arithmetic and checks
Charon's overflow settings and integer operations in the extracted LLBC before
running Lean. It also refuses an extraction that refers to `core::num` functions
such as `wrapping_add`, because the supported Rust subset cannot call them.

Cargo and rustup also obey settings that somebody else puts above the workspace.
On Linux and macOS, Verificable therefore creates a workspace only below
directories that belong to you or root and that no other user can write to.
A shared `TMPDIR` does not qualify, and neither does the usual `/tmp` on Linux.
Verificable then uses `verificable/work` in `$XDG_CACHE_HOME` or `~/.cache`,
which it creates with mode 0700. If that is not private either, for example in a
CI container whose `HOME` belongs to another user, it tries `.cache` in the home
directory that `/etc/passwd` lists for you. `--verbose` prints the location.
After a power loss, a `verificable-*` directory can remain there. You can delete
it when no check is running.

If none of them qualifies, the run stops with exit 3 and names the directories.
Then set `TMPDIR` to an existing directory that you own, with parents that only
you or root can write to. Verificable looks users and groups up in the local files
only. With accounts from a service such as LDAP, it finds no other home directory
and refuses directories that a group can write to.

The parent directories of a `--keep` path follow the same rule, but there is no
fallback. A directory that your own group can write to is accepted if the local
user and group files show nobody else in that group. The check reads owners and
permission bits, not access control lists. In WSL, choose a path in the Linux
file system, because directories under `/mnt/c` usually look writable to everyone.
Proofs do not run natively on Windows, so nothing is checked there.

The shared cache needs private directories too. If `$XDG_CACHE_HOME` or `~/.cache`
is not private, Verificable uses `.cache` in the home directory that `/etc/passwd`
lists for you, or stops with exit 3.

This rule keeps out other users. It cannot keep out other processes that run
as you. They can change your files, settings and tools at any time, also
during a run. Use a separate account or machine if you do not trust them.

### What a run takes from your setup

Each command starts with an empty environment. Verificable passes only these
variables from yours:

- `PATH`, `HOME`, `USER`, `LOGNAME`, `LANG`, `LC_ALL`, `TMPDIR`, `XDG_CACHE_HOME`,
  `XDG_CONFIG_HOME` and `CI`
- `RUSTUP_HOME`, `RUSTUP_TOOLCHAIN`, `RUSTUP_DIST_SERVER`, `RUSTUP_UPDATE_ROOT`
  and `ELAN_HOME`
- `HTTP_PROXY`, `HTTPS_PROXY`, `ALL_PROXY` and `NO_PROXY`, also in lower case,
  `SSL_CERT_FILE`, `SSL_CERT_DIR`, `CURL_CA_BUNDLE`, `GIT_SSL_CAINFO` and
  `SSH_AUTH_SOCK`
- `SDKROOT`, `DEVELOPER_DIR`, `LIBRARY_PATH`, `LD_LIBRARY_PATH`,
  `DYLD_LIBRARY_PATH` and every name that starts with `NIX_`
- `CARGO_BUILD_JOBS` and `LEAN_NUM_THREADS`
- `MIRI_SYSROOT`, for Miri only
- on Windows, also the variables that locate your profile, the system directories
  and the Microsoft C compiler

Other variables have no effect. This includes `CC`, `CFLAGS`, `LD_PRELOAD`,
`RUSTC_WRAPPER`, `GIT_CONFIG_*` and `MATHLIB_CACHE_DIR`. If a command fails, the
message names the variables that it did not receive. It never shows their values.

Extraction works offline, with a Cargo home of its own inside the workspace. That
home has only the crates from the pinned `Cargo.lock`. Verificable reads their
archives from your Cargo home, compares the SHA-256 of each one with the lock and
unpacks a fresh copy. If an archive is missing, it runs `cargo fetch --locked`
first. Only this download uses your Cargo settings, your registry credentials and
your whole environment, so a private mirror works. Verificable removes registry
tokens from the output of this command. If an archive does not match, the run
stops with exit 3 and names the file. Delete that file, so that Cargo downloads it
again.

For individual source files, `cargo verificable test` builds its programs
in the same way. Only the program for async functions uses crates, and
they are pinned like those for extraction.
To find the project files, the command first runs `cargo metadata --no-deps
--frozen --format-version 1` in your environment. This step does not build
your package, fetch dependencies or update your lockfile.

The [simulation target](#register-deterministic-simulations) builds
separately with your package's dependencies and lockfile.
Your Cargo settings have no effect on extraction or standalone file tests.
Verificable supports registry mirrors and local registries. It does not support:

- crates that exist only in a directory source, such as the output of
  `cargo vendor`, because a directory source has no archives
- a local registry that an `include`d Cargo file configures
- a linker other than the `cc` on your `PATH`

On macOS, if `cc` resolves to GCC and a panic aborts a standalone test,
try Apple's `cc` for that command only with
`PATH="$HOME/.cargo/bin:/usr/bin:/bin:$PATH" cargo verificable test echo.rs`.

Cargo also reads the settings in the directories above a workspace. Verificable
refuses `.cargo/config`, `.cargo/config.toml`, `rust-toolchain` and
`rust-toolchain.toml` there. If a project has one of them, use a `TMPDIR` or a new
`--keep` path outside that project.

Your own Cargo home is the only exception. It can be above a workspace in
`~/.cache`. Verificable then overrides compiler wrappers, linkers and flags such
as those for `sccache` or `mold`. If the file has a setting that could still change
the result, for example `[env]`, `paths`, `[patch]`, `build.rustc` or
`build.target`, the run stops with exit 3. The message names the file and the
setting. Remove the setting, or set `TMPDIR` to a private directory outside your
home directory.

cargo-hax installs Charon and Aeneas in the shared cache. Before each extraction,
Verificable compares these programs with the SHA-256 of the official ones. If one
differs, the run stops with exit 3 and names the directory to delete. The next run
installs it again.

Verificable still trusts these parts of your setup:

- the programs on your `PATH`, such as Git and the C compiler, and the directories
  in the library variables above
- the toolchains that rustup and elan installed
- cargo-hax, because you build it yourself and Verificable sees only its version
- the Lake packages in the shared cache, which Lake pins by Git revision without
  comparing every file, and the compiled Mathlib files that it downloads

### What CI reuses across runs

[Verify](https://github.com/gosuda/verificable/actions/workflows/verify.yml),
[Platforms](https://github.com/gosuda/verificable/actions/workflows/platforms.yml)
and [Windows](https://github.com/gosuda/verificable/actions/workflows/windows.yml)
use [Depot's GitHub Actions cache](https://depot.dev/docs/cache/integrations/github-actions)
for public downloads and for compiled crates.io dependencies. These are two
separate caches. Each key includes the OS, architecture, pinned tool versions,
dependency manifests, lockfiles and cache scripts.

- All four hosts reuse crates.io archives after checking their SHA-256
  against `Cargo.lock` or `lean/input.lock`.
- Linux and macOS also reuse the pinned `cargo-hax` archive and Mathlib
  `.ltar` files. The installer checks the hax archive against the published
  digest for that host. A checksum saved with each Mathlib download
  lets CI discard damaged copies.
- All four hosts reuse compiled crates.io dependencies. CI builds them with
  the Cargo fork, which keeps them apart from the crates in this repository.
  The cache accepts only crates named in `Cargo.lock` or `lean/input.lock`.
  Its key also covers the runner image and the C compiler version. If an
  entry is missing or damaged, CI compiles the dependencies from source.

CI saves new entries only on pushes to `main`, after the job's checks pass.
To check reuse, run the same workflow on `main` with `registry` set to
`false`. This run reads both caches and reports `cache-hit` and restored
file counts. Tools download any missing files as usual. Pull requests skip
the download cache. They can read the compiled dependencies from `main`, but
they never save any. Contract review and published-crate checks use neither
cache.

On pull requests, Verify runs the Rust suites and proof regressions on
separate runners. Pushes and manual runs use one runner for both. The
integration job requires all scheduled checks to pass.

Even after a cache hit, Verify starts with an empty Verificable cache.
After checking cold and warm builds and recovery from damage, it copies
only the checked Lake packages and Vermilion build outputs to a second
local cache. Separate locks let two checks run in parallel. Both caches
stay on that runner. Each verification starts from the current Rust,
generates its own extraction, source model, proofs and audit, and repeats
the kernel checks. CI never reuses compiled Verificable code or verification
results across runs.

## Scope and trust

- Use Rust 2024 and scalar `u8`, `u16`, `u32`, `u64` or `bool` values.
  Free functions take at least one argument and return a scalar.
  Use lowercase ASCII names starting with a letter, simple arithmetic,
  comparisons, Boolean operators, immutable lets and `if/else` expressions.
- Input is limited to 2 MiB and 262,144 tokens. Excessive nesting or long
  expression chains can also block parsing.
- Selected declarations must avoid names that the Lean extraction already
  uses. `ok`, `fail`, `panic`, `cont`, `done` and `lift` are examples that
  apply everywhere. Functions cannot be called `pre`, `post`, `spec`, `proof`
  or `subject`. Methods and struct fields cannot be called `mk` or `rec`, nor
  enum variants `core` or `rec`. Types cannot be called `Bool`, `Unit`, `True`,
  `Nat`, `Array` or `Slice`. The error names the declaration to rename.
- Arguments pass by value, with one optional `&T` or `&mut T` in first
  position. This form supports reads and direct writes through the borrow.
  It excludes explicit lifetimes, reborrowing, `requires` and helper calls.
- Use inherent methods on same-file named structs with scalar fields.
  Supported forms include `&self`, updates through `&mut self` and simple
  associated functions. Some direct getters also accept complete receivers
  containing same-file enums. The report lists included types and any
  excluded generated `Debug` formatters.
- Omit contracts entirely or give each eligible target one `#[hax_lib::ensures]`
  and at most one `#[hax_lib::requires]`. Unsupported explicit contracts
  block selection. A private inline `#[cfg(test)] mod tests` may remain.
- Apart from the [one-step calls](#check-a-function-in-place) described above,
  targets must be self-contained. Use integration tests for
  [call chains and helper preconditions](https://github.com/gosuda/verificable/issues/4).
  Cover [nested fields and multiple borrows](https://github.com/gosuda/verificable/issues/5)
  with state assertions and [loops with multiple changing values](https://github.com/gosuda/verificable/issues/6)
  with property tests. External constants, macro expansion, conditional
  definitions, unsafe code, generics, escaping borrows, aliasing, iterators
  and other loops are unsupported. Keep ordinary build and concurrency
  tests in CI.

### How Lean checks the translation

The **cargo hax → Charon → Aeneas → Lean** pipeline translates a temporary
Rust crate. It can contain a generated method wrapper or a rewritten
postcondition. Verificable also parses the original Rust with `syn`. A
[separate interpreter](https://github.com/gosuda/verificable/blob/v0.4.0/src/correspondence.rs)
reads the selected functions, contracts and relevant type declarations
from that original source and generates a second Lean model.

- **Structure.** The [audit](https://github.com/gosuda/verificable/blob/v0.4.0/lean/Audit.lean)
  checks target names, definitions, call arguments, wrapper construction
  and field order. For methods Lean also proves that reading the fields
  of a newly constructed receiver recovers the original values.
- **Correspondence.** Lean proves equality of the actual extracted
  `RustM` functions and the source model for the body, any `requires`
  and the postcondition (always true in panic-freedom mode). Equality
  covers **all inputs**, even those excluded by `requires`. It includes
  [checked arithmetic](https://github.com/gosuda/verificable/blob/v0.4.0/lean/Source.lean),
  branching, short-circuit evaluation, possible panics, the return value
  and the final borrowed value or receiver fields. Postconditions must
  agree on every candidate result and final state.
- **Contract.** Verificable checks how the actual `.spec` applies those
  definitions in argument order. Lean [proves](https://github.com/gosuda/verificable/blob/v0.4.0/lean/SpecAudit.lean)
  that `.spec` is equivalent to the following rule for every input.
  If the precondition is absent or returns `true`, the body must succeed
  and the postcondition must return `true` on its output.

For [`increment` in `packet.rs`](#verify-a-specific-rule),
`Verificable.Source.increment.body_eq` covers even the overflow at 255.
`subject.increment.spec.correspondence` establishes what the contract
means. `subject.increment.spec.proof` guarantees success only through 254.
In `Check`, [`Verificable.Source.increment.correct`](https://github.com/gosuda/verificable/blob/v0.4.0/lean/CorrespondenceAudit.lean)
combines the contract and correspondence proofs to show that the source
model succeeds and satisfies its postcondition for every byte below 255.

**Why check the translation?** For an [`Account`](https://github.com/gosuda/verificable/blob/v0.4.0/cases/account.rs)
with `(balance, id) = (3, 9)`, `account.set(7)` returns 3 and leaves
`(7, 9)`. The [`return-and-contract` regression test](https://github.com/gosuda/verificable/blob/v0.4.0/ci/translation.py)
keeps the original and temporary Rust fixed and edits copies of the
extracted body and postcondition. Both now use the ID, 9, as the result.
The final fields stay correct. The test deliberately injects this error
for [issue #3](https://github.com/gosuda/verificable/issues/3). It gives
no evidence of a hax defect.

The 0.3.0 verifier proved, audited and replayed the altered contract.
Since 0.3.1, both equalities fail before contract proof search. The CLI
exits 3 with `error.stage = "correspondence"`, `verified = false` and
`replayed = 0`. A separate `spec-arguments` test swaps the inputs to
both the body and postcondition inside `.spec`. The audit rejects that
change even though the individual functions still match.

<details>
<summary>Reproduce the translation checks</summary>

Run from the 0.4.0 Git checkout with Python 3.9 or later, Rust 1.100.1,
the [proof tools](#set-up-hax-and-lean) and CI's official hax archive.
Check `cargo verificable --version` before each run. Use a fresh private
directory for each version, outside any project with Cargo overrides.

| CLI on `PATH` | Command |
| --- | --- |
| 0.4.0 | `python3 -B ci/translation.py --quick --fresh "$HOME/translation-040"` |
| [0.3.0 baseline](https://github.com/gosuda/verificable/tree/v0.3.0) | `python3 -B ci/translation.py --baseline --fresh "$HOME/translation-030"` |

`--quick` runs both edits above through the CLI and checks the other
edits directly in Lean. Omit it to repeat extraction for every edit.
The controls cover free functions, methods, scalar borrows and calls.

</details>

### What the proof assumes

The proof depends on source selection, the Rust parser and interpreter,
the scalar and [hax models](https://pereq.dev/hax/manual/faq/trust/),
Aeneas's `RustM` and loop semantics, the toolchain, imported libraries,
the audit code and Lean's kernel. Verification requires all the proofs.
A failed equality can mean the checker could not establish a match.
The checks leave general compiler correctness, compiled binaries and
arbitrary Rust outside their scope. Sampled Rust
tests and schedule comparisons cover only the cases observed. Check the
contract against the intended behavior separately.

### How the proof runs

Verificable takes theorem statements from `Subject/Extraction/ProofObligations.lean`,
discards the template proofs and unfolds the extracted functions and contracts.
`hax_mvcgen` generates conditions for panic freedom and the postcondition
under the precondition. Vermilion's `vrml` handles the remaining goals.
Only `propext`, `Classical.choice` and `Quot.sound` may occur in
`Lean.collectAxioms`. Any `sorryAx` fails.

hax 0.5.1 can translate a Boolean equality in a postcondition to a Lean
proposition where a Boolean is required. For supported free functions,
`normalized_postcondition=true` records a local rewrite of `L == R` where
`L` compares unsigned scalars and `R` is a known Boolean expression. The
temporary Rust copy uses `if L { R } else if R { false } else { true }`.
It evaluates each side once, in order. Original byte ranges, method bodies
and generated Lean statements stay intact. See the
[translation controls](https://github.com/gosuda/verificable/actions/runs/52285494422).

Each proof starts with one original obligation. `goals=0` requires a
complete proof from `hax_mvcgen`. Otherwise every residual goal needs
a recorded Vermilion discharge. `Theorem::used_vrml` distinguishes the
two cases. Both require the audit and [all three kernel replays](#inspect-the-proof-evidence).
Missing, duplicate or inconsistent evidence, mixed errors,
malformed diagnostics and proof transcripts over 4 MiB prevent success.

Verificable checks three functions in its own [evidence checker](https://github.com/gosuda/verificable/blob/main/src/proof/evidence.rs).
`complete_records` accepts a nonzero target count only when the counts of
goal reports, completed proofs and audits match it. `complete_trace` accepts
one tactic record per residual goal and rejects invalid tactics. Both
contracts cover every input. For `accumulate_goals`, the caller must ensure
the sum fits in `u64`. Lean checks that the total never decreases and grows
by exactly the new goal count. Rust tests check that the caller rejects sums
above `usize::MAX`. Log parsing and the soundness of the verifier as a whole
remain outside these proofs.

Verificable relies on [parts of your setup](#what-a-run-takes-from-your-setup)
and does not sandbox external tools. Use a disposable, isolated
environment with trusted caches and no credentials for untrusted inputs.

## Protect contracts in GitHub Actions

A proof can pass after someone changes both the code and the rule it
checks. Keep a reviewed revision outside the proposed change. CI can
then compare both versions without an agent or a skill.

### Start with one file

For a public repository with a registered `src/lib.rs`, save this as
`.github/workflows/contracts.yml`. Adjust the source and test paths for
your project. The example checks out the base, reads the proposed file
as data and fails on any change to the registration or declarations.
It needs Rust and Cargo, but no proof tools.

```yaml
name: Check contracts
on:
  pull_request:
    branches: [main]
permissions:
  contents: read
jobs:
  compare:
    name: Verificable contracts
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@d23441a48e516b6c34aea4fa41551a30e30af803
        with:
          ref: ${{ github.event.pull_request.base.sha }}
          persist-credentials: false
      - name: Compare one registered file with the PR base
        shell: bash
        env:
          NUMBER: ${{ github.event.pull_request.number }}
          HEAD_SHA: ${{ github.event.pull_request.head.sha }}
        run: |
          set -euo pipefail
          git fetch --no-tags --depth=1 origin "refs/pull/$NUMBER/head"
          test "$(git rev-parse FETCH_HEAD)" = "$HEAD_SHA"
          git rev-parse HEAD FETCH_HEAD
          git cat-file blob HEAD:tests/verificable.rs >/dev/null
          git diff --quiet HEAD FETCH_HEAD -- tests/verificable.rs
          test "$(git ls-tree FETCH_HEAD -- src/lib.rs | cut -f1 -d' ')" = 100644
          git cat-file blob FETCH_HEAD:src/lib.rs > "$RUNNER_TEMP/proposed.rs"
          cargo install --locked --root "$RUNNER_TEMP/cli" --version '=0.4.0' verificable
          "$RUNNER_TEMP/cli/bin/cargo-verificable" compare --json \
            --baseline src/lib.rs "$RUNNER_TEMP/proposed.rs"
```

Exit 5 stops this minimal workflow for review. A body-only edit can
pass the comparison. Keep your normal `cargo test` job and use
[`compare --recheck`](#compare-a-proposed-change) with the proof tools
to test the old contract against the new body.

### How this repository checks a pull request

The [full workflow](https://github.com/gosuda/verificable/blob/main/.github/workflows/contracts.yml)
adds independent examples, proofs and an approval step.

1. **Compare.** Build the CLI from the PR base SHA. Read the proposed
   head SHA from the event and check it against the fetched Git commit.
   The [base policy](https://github.com/gosuda/verificable/blob/main/ci/contract_baseline.py)
   lists the protected sources. Check their targets, scope, types,
   preconditions and postconditions. Recreate the registration from
   the proposed evidence source and compare it byte for byte. Both a
   changed contract and its regenerated test stay visible.
2. **Recheck.** On a separate disposable runner, prove the reviewed
   contracts on changed bodies. Also prove changed declarations under
   the new rules. Run the [reviewed Rust tests](https://github.com/gosuda/verificable/blob/main/ci/contract_examples.py)
   against the proposed implementations, even if the PR edits its tests.
   Changing both occurrences of `amount > 0` to `amount > 1` in Quota
   fails the earlier proof and violates the one-unit example.
3. **Decide.** Confirm that the PR is still open against `main` and
   both SHAs still match, even for a body-only edit. By default, changes to
   rules, independent examples, registration or policy need an
   [independent review](https://github.com/gosuda/verificable/blob/main/ci/contract_review.py).
   A human reviewer with write access other than the PR author must
   approve the current head. Use the exact line printed by the comparison
   as the entire approval body, replacing both placeholders with full SHAs.

```text
Verificable-Approve: <base-sha> <head-sha>
```

When approval is required, a new base or head needs fresh approval.
A dismissed approval or a request for changes can block the check.

For a solo project, set the repository variable
`VERIFICABLE_REQUIRE_INDEPENDENT_APPROVAL` to `false` under **Settings →
Secrets and variables → Actions → Variables**. Only lowercase `false`
turns off the workflow's approval check. An unset or different value
keeps it on. When approval is off, changes flagged for review still
produce a warning. The comparison, proof rechecks, independent examples
and live SHA checks still run. GitHub branch protection rules are separate.

Neither approval nor this setting can override a
missing registration, lost coverage, an unavailable recheck, a failed
proof or a failing example. Handle incompatible requirements in a separate
reviewed migration. A push to `main` runs the workflow's self-tests against
that commit. It cannot retroactively review a direct push.

### Require the check before merging

A workflow reports a result. To enforce it, configure a
[branch protection rule](https://docs.github.com/en/repositories/configuring-branches-and-merges-in-your-repository/managing-protected-branches/about-protected-branches)
for `main` under **Settings → Branches**.

- Require a pull request, at least one independent approval and dismissal
  of stale approvals. Require code-owner review for workflow files, the
  policy, the independent tests and the ownership rules themselves.
- Require the unique **Verificable contracts** check from GitHub Actions
  and your normal test job. Require an up-to-date branch before merging.
- Disable bypass if the rule should apply to administrators too.
  Run proposed Rust on isolated runners without secrets or write access.

Protect the workflow definition itself. GitHub reads the
[workflow YAML for PR and review events](https://docs.github.com/en/actions/reference/security/securely-using-pull_request_target)
from the proposed merge commit. Selecting a base SHA for the CLI and
tests still allows the PR to propose changes to the steps that run them.

Enabling the workflow alone leaves repository settings unchanged.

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
It skips Verus, `vrml_gen` and `vrml_check`. Two patches to `Vermilion.Obligations`
[remove the SMT dependency](https://github.com/gosuda/verificable/blob/main/ci/without-smt.patch)
and [adapt tactic selection](https://github.com/gosuda/verificable/blob/main/ci/heuristics.patch).
The other eleven vendored Lean modules match upstream. See
[NOTICE](https://github.com/gosuda/verificable/blob/main/NOTICE) and
[Apache-2.0](https://github.com/gosuda/verificable/blob/main/LICENSE).

### Where tactic selection helps

Verificable usually tries `grind` first. When a strict comparison involves
a product of variables or a sum containing one, it can try `nlinarith` first.
A failed attempt restores the goal for the next tactic. Verificable also
tries `simp_all` followed by `grind` or `nlinarith`.

The [comparison](https://github.com/gosuda/verificable/blob/main/ci/compare_tactics.py)
behind the [results table](#why-verificable) uses the same hax extraction
for both versions and checks that each receives identical hypotheses
and goals. The [Rust examples](https://github.com/gosuda/verificable/blob/main/ci/controls.sh)
run without SMT. The [recorded CI run](https://github.com/gosuda/verificable/actions/runs/52321548382/job/161817320831)
shows the tactics and remaining goals. Every verified theorem passes the
axiom audit and Lean kernel replay. An open goal means the proof is incomplete.

For `u16` dimensions `r, c < 255`, the grid contract proves
`(r + 1) * (c + 1) - r * c == r + c + 1` without overflow or underflow.
Simplifying before `grind` closes the equality that the fixed order leaves
open. An independent Lean control that tries `grind` and `nlinarith` both
before and after `simp_all` also proves `added_cells` and `savings`.

On `bulk_savings`, both versions prove the contract. Goal 33 closes
with `clip_nlinarith` in the fixed order and with `nlinarith` in Verificable.
The extra combinations prove two more of these contracts. This comparison
does not measure full Vermilion with SMT or establish a speedup.

## Evidence

The earlier packet example required only a larger result for `increment`.
Its [installed package run](https://github.com/gosuda/verificable/actions/runs/52264563282)
records five `[vrml.ladder] discharged by grind` traces. Removing `vrml`
leaves goals open. The [hax tutorial](https://pereq.dev/hax/manual/lean/tutorial/panic-freedom/)
baseline with `grind` alone also succeeds, so these examples show no
advantage over `grind`. In the tactic comparison, `nlinarith` alone
leaves all five packet goals open. The [unmodified upstream control](https://github.com/gosuda/verificable/actions/runs/52264858119)
reports the same five discharges and tests cvc5 separately.

The current packet contract also requires the exact increment. It produces
seven goals, four for `increment` and three for `valid_length`. In the
[same comparison](https://github.com/gosuda/verificable/blob/main/ci/compare_tactics.py),
`grind` closes all seven and `nlinarith` alone leaves all seven open.

A [Depot Ubuntu 24.04 x86-64 run](https://github.com/gosuda/verificable/actions/runs/52286852708)
on `depot-ubuntu-24.04-4` measured 187.73 seconds with an empty Verificable cache and
20.12 seconds on the next invocation of that earlier packet example. These
times include fresh extraction and replay and vary by machine and network.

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
