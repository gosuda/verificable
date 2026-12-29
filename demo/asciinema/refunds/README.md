# Two refunds, one missing debit

Buyers A and B each request ₩7,000 from a seller with ₩10,000.
Check one rule after each step. **Balance + approved refunds = ₩10,000.**

[Watch the 24-second GIF](refunds.gif) or play the [asciicast](refunds.cast)
locally in a terminal at least 56 columns wide and 13 rows tall.
Run all commands from the root of this experimental checkout.

```sh
asciinema play demo/asciinema/refunds/refunds.cast
```

## Read the first failing schedule

| Step | A's saved balance | B's saved balance | Account balance | Approved so far |
| --- | ---: | ---: | ---: | ---: |
| Start | — | — | ₩10,000 | ₩0 |
| `A.load` | ₩10,000 | — | ₩10,000 | ₩0 |
| `B.load` | ₩10,000 | ₩10,000 | ₩10,000 | ₩0 |
| `A.store` | ₩10,000 | ₩10,000 | ₩3,000 | ₩7,000 |
| `B.store` | ₩10,000 | ₩10,000 | **₩3,000** | **₩14,000** |

B subtracts ₩7,000 from the old ₩10,000 and writes the same ₩3,000
that A just wrote. The second approval leaves the balance untouched.
Now ₩3,000 + ₩14,000 = ₩17,000. One debit is missing.

## Run and replay the model

Use Rust 1.89 or later, Lean 4.36.0 and Lake. Choose a new name for
`first.json` if it already exists. The recorder refuses to overwrite it.

```sh
cargo run --locked --quiet --example lean_schedule
cargo run --locked --quiet --example lean_schedule -- record first.json
cargo run --locked --quiet --example lean_schedule -- replay first.json
```

The [Rust scheduler](../../../src/testing/schedule/lean.rs) explores the
steps that [Lean makes available](../../../examples/lean_schedule/Refund.lean).
It sends the chosen actions back to Lean, which recomputes each state.
The two agreed on all 14 paths. The recorder saves the first failure and
the last command checks it again, including which actions were possible
at each step.

| Update | Both approved / schedules | Retries across all schedules |
| --- | ---: | ---: |
| Separate load and store | 4/6 | 0 |
| Compare-and-exchange (CAS) | 0/6 | 4 |
| Mutex | 0/2 | 0 |

With CAS, a stale value forces another read. The losing request now
fails because only ₩3,000 remains. A mutex puts the check and debit
in one step, leaving only two possible orders. These counts cover logical
schedules for this input. They do not estimate real-world race frequencies.

## Check each claim

- **Real threads.** The [Rust test](../../seller-balance/races.rs) makes
  both buyers read before either writes. The split update approves two
  refunds. CAS and the mutex each approve one. All three leave ₩3,000.
- **Rust contract.** Check the LLM's [draft](../../seller-balance/policy.rs)
  against the seller's rules. Verificable closed 21 goals for the pure
  `next_balance` calculation. Lean replayed one theorem with no precondition.
- **Property tests.** The [Rust wrappers](../../seller-balance/balance.rs)
  each passed 1,000 generated inputs with seed 0. Each call checks the
  decision and resulting balance in isolation. The CLI reports `tested`
  and exits 6 for each wrapper.
- **Model proof.** The [proofs](../../../examples/lean_schedule/Proofs.lean)
  use the same `Refund.step` as the simulation. For any two natural-number
  requests, every valid CAS or mutex step preserves the sum above.
  A separate theorem confirms the split counterexample.

The model assumes atomic CAS and mutex operations. It can approve a zero
refund. The Rust policy rejects zero and also handles deposits and overflow.
The proofs leave concurrent Rust code, hardware memory ordering and
progress outside their scope.

```sh
bash demo/seller-balance/reproduce.sh --rust
bash demo/seller-balance/reproduce.sh
bash examples/lean_schedule/check.sh
```

The first command needs a Rust target with 64-bit atomics. The second
adds the [proof tools](../../../README.md#install-the-proof-tools) and
tests a broken guard before restoring the policy. The third needs GNU
`timeout`. It compares intermediate states with a Rust model, checks
axioms and kernel replay, then deliberately breaks CAS in a temporary
copy. The expected proof failure is part of that check.

## Regenerate the recording

Use the tools above and Python 3.9 or later. The GIF uses agg 1.9.0
and Menlo. DejaVu Sans Mono is the fallback. The font can change the GIF.

```sh
python3 demo/asciinema/refunds/record.py --check
python3 demo/asciinema/refunds/record.py
```

`--check` compares a fresh run with the committed cast byte for byte.
Without it, [the script](record.py) rebuilds both assets. It checks exit
codes, proof and test results, all schedule rows and the saved states
against the replay. It formats selected values into an output-only
[asciicast v2](https://docs.asciinema.org/manual/asciicast/v2/).
The four scenes use edited timing. No shell input, environment or raw
build logs enter the recording. Nothing is uploaded.
