# One seller, two refunds, one approval

Two buyers each request ₩7,000 from ₩10,000. Either buyer may win.
**Count approvals as well as money.** All three runs below leave ₩3,000.

| Update | Refunds approved | Final balance | Meets the rule? |
| --- | ---: | ---: | --- |
| Mutex | 1 of 2 | ₩3,000 | Yes |
| Strong compare-and-exchange (CAS) | 1 of 2 | ₩3,000 | Yes |
| Separate atomic load and store | 2 of 2 | ₩3,000 | No |

The [thread test](races.rs) forces the last outcome with a barrier between
reading and writing. Both buyers read ₩10,000 before either writes. Even
`SeqCst` permits both stores of ₩3,000. The test passes when it reproduces
this bug. The other two runs check the allowed outcome independently.
Different buyers can win in different runs.

## Run from the repository root

```sh
bash demo/seller-balance/reproduce.sh --rust
bash demo/seller-balance/reproduce.sh
bash demo/seller-balance/reproduce.sh --bench
```

Use stock Cargo and a Rust target with 64-bit atomic support. The
middle command also needs the [proof tools](../../README.md#install-the-proof-tools).
It builds this checkout's CLI and checks the expected failures before
restoring the original policy. Append a new directory name to keep the
temporary Cargo package. The script concatenates [policy.rs](policy.rs)
and [balance.rs](balance.rs) so both Rust implementations and the
single-file test harness call the exact function supplied to Lean.

## What counts as correct?

The balance is a `u64` in whole won. Reject zero in either direction.
Credit a positive deposit in full if it fits. Refund a positive amount
in full if funds suffice, including an exact withdrawal. Every rejection
must preserve the balance. A change therefore means success.

**Mutex is the performance baseline. CAS is the experiment.** The policy
judges both. The `next_balance` postcondition specifies the exact difference
and direction on success and equality on rejection, with no input restriction.
For isolated wrapper calls, `conforms` uses Rust's checked arithmetic to
check both the returned decision and the observed balance independently.

The script changes only `balance >= amount` to `balance > amount` in a
temporary copy. For a ₩10,000 refund from ₩10,000, both wrappers return
`(false, 10000)` where the rule requires `(true, 0)`. The same contract
leaves a goal open (exit 1). The Rust assertion supplies the actual
counterexample (exit 101). Property tests also find a full refund of ₩3
that each wrapper rejects (exit 7, replay token `v1-030301`).

### Evidence for the original code

At [1f2a678](https://github.com/gosuda/verificable/commit/1f2a67828e562e41811a2c501a0f9e65052da31d)
the PR #10 CLI printed `0.1.2`. The CLI tests select each target separately
with `--function`.

| Scope | Check | Result |
| --- | --- | --- |
| `policy.rs` | Direct proof | `contracts`, no precondition, 21 goals closed by `grind`, one theorem replayed, exit 0 |
| `next_balance` | `test` / `test --prove` | `proof_required` (8) / `verified` (0) |
| `locked`, `cas` | `test` or `test --prove` | Both `tested` (6), 1,000 single calls each, seed 0, no filtering |
| `race` | `test` or `test --prove` | `unsupported` (2). The CLI cannot schedule `std::thread::scope`. |
| Rust tests | `--rust` | Five passed, including 32,768 deposits of ₩5 from eight buyers, zero, overflow and exact limits |

Lean replayed `subject.next_balance.spec.proof` with `propext`,
`Classical.choice` and `Quot.sound`. This proves panic freedom and the
pure contract for every input. Direct proofs of both wrappers and `race`
were rejected (exit 2). The synchronous property tests never race calls.
The Rust threads sample real schedules. **Linearizability and lock-freedom
remain unproved.**

## Can this update be lock-free?

Yes, for one in-memory word on a target with [64-bit atomics](https://doc.rust-lang.org/std/sync/atomic/index.html#portability).
The intended point of effect is a successful CAS, or the read that justified
a rejection. A failed strong CAS sees a different balance. Some writer
made progress, and this buyer recomputes from the observed value. One buyer
can retry indefinitely. [Relaxed](https://doc.rust-lang.org/std/sync/atomic/enum.Ordering.html#variant.Relaxed)
suffices here because no other data is published with that word. Identical
balances can hide different histories. This example has no payment ledger,
durability, idempotency keys or atomic transfer across accounts.

## Benchmark

[The program](bench.rs) prints aggregate throughput in **millions of
successful deposits per second**, median [Q1, Q3]. These are the results
of one `--bench` run on an Apple M4 Max (12 performance and 4 efficiency
cores, 64 GiB, AC power), macOS 26.5.1 (25F80), Rust and Cargo 1.100.1,
`aarch64-apple-darwin`, stock release profile, system C linker.

| Buyers | Mutex | CAS |
| ---: | ---: | ---: |
| 1 | 220.15 [218.50, 225.11] | 568.09 [562.48, 578.18] |
| 2 | 27.84 [22.63, 38.12] | 295.64 [257.00, 328.84] |
| 4 | 45.82 [35.40, 48.81] | 95.64 [91.53, 109.79] |
| 8 | 62.29 [61.82, 63.60] | 25.88 [24.45, 29.05] |
| 16 | 69.30 [67.59, 71.09] | 14.85 [12.14, 18.34] |

Each run splits **4,194,304 deposits of ₩1** evenly across buyers sharing
one fresh zero balance. Buyers start at a barrier. The timed interval
spans the earliest worker start to the latest finish, excluding thread
creation and joins. Every run checks the approval count and final balance.
For each buyer count the program alternates which implementation runs
first, discards two warm-up pairs and measures twelve pairs. Q1 and Q3
are the medians of the lower and upper halves.

CAS had higher median throughput at 1, 2 and 4 buyers here. Mutex led at
8 and 16. A repeat with the same binary gave the same ordering. Competing
writes to one cache line and repeated CAS attempts can cost CPU time.
Scheduling and background work affect the figures, especially on a shared
machine with no core pinning. These rates measure one hot balance and
exclude payment processing, storage and network I/O.
