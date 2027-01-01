# Two refunds, one missing debit

Buyers A and B each request ₩7,000 from a seller with ₩10,000.
Check one rule after each step. **Balance + approved refunds = ₩10,000.**

[Watch the 24-second GIF](refunds.gif) or play the [asciicast](refunds.cast)
locally in a terminal at least 56 columns wide and 13 rows tall.
Run the commands from the root of the [0.7.0 checkout](https://github.com/gosuda/verificable/tree/v0.7.0)
with Rust 1.89 or later, Lean 4.36.0 and Lake.

```sh
asciinema play demo/asciinema/refunds/refunds.cast
```

## Read the first failing schedule

The first frame shows both reads from the saved split load/store replay.
Watch the last two rows appear as A writes, then B. The next scenes
compare real threads, the proofs and single-call tests, and all 14 schedules.

| Step | A's saved balance | B's saved balance | Account balance | Approved so far |
| --- | ---: | ---: | ---: | ---: |
| Start | - | - | ₩10,000 | ₩0 |
| `A.load` | ₩10,000 | - | ₩10,000 | ₩0 |
| `B.load` | ₩10,000 | ₩10,000 | ₩10,000 | ₩0 |
| `A.store` | ₩10,000 | ₩10,000 | ₩3,000 | ₩7,000 |
| `B.store` | ₩10,000 | ₩10,000 | **₩3,000** | **₩14,000** |

B subtracts ₩7,000 from the old ₩10,000 and writes the same ₩3,000
that A just wrote. The second approval leaves the balance untouched.
Now ₩3,000 + ₩14,000 = ₩17,000. One debit is missing.

## Check 14 schedules and replay the first failure

The first command lists all 14 schedules for the two ₩7,000 requests.
The next two save and replay the first failure. Use a fresh filename
for each recording.

```sh
cargo run --locked --quiet --example lean_schedule
cargo run --locked --quiet --example lean_schedule -- record first.json
cargo run --locked --quiet --example lean_schedule -- replay first.json
```

The [Rust scheduler](../../../src/testing/schedule/lean.rs) traverses the
state table that [Lean exports](../../../examples/lean_schedule/Refund.lean).
Lean executes the chosen actions again. The two agreed on all 14 paths,
including which actions were possible at each step.

| Update | Both approved / schedules | Retries across all schedules |
| --- | ---: | ---: |
| Separate load and store | 4/6 | 0 |
| Compare-and-exchange (CAS) | 0/6 | 4 |
| Mutex | 0/2 | 0 |

With CAS, a stale value forces another read. The losing request now
fails because only ₩3,000 remains. A mutex puts the check and debit
in one step, leaving only two possible orders. These counts cover logical
schedules for this input. They do not estimate real-world race frequencies.

## Vary the inputs and the order together

The [combined example](../../../examples/refund_schedule/main.rs) prepares
each `(balance, refund A, refund B)` triple once. It runs three Rust
implementations and a virtual network on the same inputs. For each thread
schedule, it [compares the Rust and Lean states](../../../examples/refund_schedule/compare.rs)
after every step, including the balance, approvals and retries.

```sh
cargo run --locked --quiet --example refund_schedule
cargo run --locked --quiet --example refund_schedule -- record refunds.json
cargo run --locked --quiet --example refund_schedule -- replay refunds.json
```

Seed 0 gives three fixed inputs, `(10000, 7000, 7000)`, `(10000, 7000, 3000)`
and `(0, 0, 0)`, plus 32 generated inputs. These counts cover the first
35 inputs, before shrinking.

| Model | Schedules checked | Failures |
| --- | ---: | ---: |
| Separate load and store | 196 | 120 |
| CAS | 196 | 0 |
| Mutex | 70 | 0 |
| Virtual network with one decision per refund ID | 175 | 0 |

The generated inputs are a sample. Each Rust or network model gets the
same seed and limits for a given input, with up to 8 depth-first paths,
2 additional samples and 32 steps per path. Lean checks every thread
order. This run covered every modeled order for each tested input, with
zero sampled schedules and zero interruptions.

The 120 split failures are expected. In the first generated failure,
the balance and both requests equal `u64::MAX`. The example checks 64
smaller inputs and keeps the original failure alongside `(1, 1, 1)`.
In that smaller case, both ₩1 refunds succeed against a balance of ₩1.

### A wrong rejection can still balance the books

A [faulty CAS](../../../src/testing/threads/tests/batch.rs) declines a
request as soon as another buyer changes the balance. An isolated call
never reaches that branch. Even with contention, ₩7,000 plus ₩7,000
produces the expected one approval. With ₩7,000 plus ₩3,000, **both
requests fit**. The saved CAS path shows B losing the race, reading the
remaining ₩3,000 and retrying successfully. Both buyers get a refund
and the balance reaches zero.

```sh
cargo test --locked --lib conserving_money_can_hide_a_wrong_rejection_after_a_stale_cas
```

### A lost reply should never cost a second debit

In the saved [virtual network](../../../examples/refund_schedule/network.rs)
path for the two ₩7,000 requests, A's first reply is lost. A duplicate
request arrives at tick 3. A times out at tick 5 and retries with the
same ID. The server reuses the original decision. A late reply at tick 7
leaves the balance at ₩3,000 and total approvals at ₩7,000.

### What replay checks

Replaying a raw [thread trace](../../../src/testing/threads.rs) checks
which steps were runnable and which one ran. The library's
[`cases::Failure`](../../../src/testing/cases/recording.rs) also stores the
model ID, input, seeds, observed states and failure kind. Its `replay_for`
checks the expected input and requires the same observations and failure.

The [combined example](../../../examples/refund_schedule/record.rs) also
checks the saved limits, approval totals and virtual network events.
`record` runs the batch and keeps one path per model for the two
positive fixed cases, the original generated failure
and its smaller version. `replay` checks those paths against the saved
observations without generating inputs or searching for new schedules.
It exits successfully when both the split defect and the successful CAS
retry recur as recorded. A changed outcome or budget makes replay fail.

The thread examples start both calls ready and model sequentially
consistent atomics or a single lock. Network faults occur in virtual time.
These runs leave OS scheduling, weak memory and real sockets outside their scope.

## Check each claim

- **Real threads.** The [Rust test](../../seller-balance/races.rs) makes
  both buyers read before either writes. The split update approves two
  refunds. CAS and the mutex each approve one. All three leave ₩3,000.
- **Rust contract.** Check the LLM's [draft](../../seller-balance/policy.rs)
  against the seller's rules. The pure `next_balance` calculation has
  21 goals and one contract theorem with no precondition. Verificable 0.7.0
  also [checks the translation](../../../README.md#how-lean-checks-the-translation)
  of the body and postcondition against a model of the original Rust.
- **Property tests.** The [Rust wrappers](../../seller-balance/balance.rs)
  each passed 1,000 generated inputs with seed 0. Each call checks the
  decision and resulting balance in isolation. The CLI reports `tested`
  and exits 6 for each wrapper.
- **Model proof.** The [proofs](../../../examples/lean_schedule/Proofs.lean)
  use the same `Refund.step` as the simulation. For any two natural-number
  requests, every valid CAS or mutex step preserves the sum above.
  A separate theorem confirms the split counterexample.

The Lean model assumes atomic CAS and mutex operations. Both the model
and the Rust simulation examples can approve a zero refund. The seller's
Rust policy rejects zero and also handles deposits and overflow. The
proofs leave concurrent Rust code, the Rust transformation, the network
and progress outside their scope.

To inspect the policy proof, run
`cargo verificable --json demo/seller-balance/policy.rs` with the
[proof tools](../../../README.md#install-the-proof-tools).
In `theorems[0].correspondence`, `body`, `post` and `spec` name proofs.
`pre` and `layout` are `null` for this unconditional free function.
The [kernel replays](../../../README.md#inspect-the-proof-evidence)
are separate from replaying a saved refund schedule.

```sh
bash demo/seller-balance/reproduce.sh --rust
bash demo/seller-balance/reproduce.sh
bash examples/lean_schedule/check.sh
```

The first command needs a Rust target with 64-bit atomics. The second
adds the [proof tools](../../../README.md#install-the-proof-tools) and
tests a broken guard before restoring the policy. The third needs GNU
`timeout`. It compares intermediate states with transformed Rust code, checks
axioms and kernel replay, then deliberately breaks CAS in a temporary
copy. The expected proof failure is part of that check.

## Regenerate the recording

Use the tools above and Python 3.9 or later. The GIF uses agg 1.9.0
and Menlo. DejaVu Sans Mono is the fallback. The font can change the GIF.

```sh
python3 demo/asciinema/refunds/record.py --check
python3 demo/asciinema/refunds/record.py
```

`--check` disables Verificable result reuse and compares a fresh cast
with the committed one after normalizing CRLF. It checks the cast and GIF
against [SHA256SUMS](SHA256SUMS) without a renderer. Without `--check`,
[the script](record.py) rebuilds both assets and their checksums. It checks exit
codes, proof and test results, all schedule rows and the saved states
against the replay. It formats selected values into an output-only
[asciicast v2](https://docs.asciinema.org/manual/asciicast/v2/).
The four scenes use edited timing. No shell input, environment or raw
build logs enter the recording. Nothing is uploaded.
