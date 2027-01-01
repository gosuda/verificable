# Challenge a refund contract

A refund should pay the smaller of the amount paid and the amount requested.
For a payment of 10,000 and a request for 100, the reviewer expects 100.
Both functions in [weak.rs](weak.rs) satisfy `r <= paid`. One returns zero
and the other returns 10,000. The same cap accepts both wrong answers.

Use the Verificable CLI from this checkout or its matching release.
Run these commands from the repository root. The two weak refunds exit 5.
The [minimum](minimum.rs) exits 0.

```sh
cargo verificable challenge --function refund_zero --examples demo/challenge/refund.json demo/challenge/weak.rs
cargo verificable challenge --function refund_full --examples demo/challenge/refund.json demo/challenge/weak.rs
cargo verificable challenge --json --examples demo/challenge/refund.json demo/challenge/minimum.rs
```

Look at `original.examples[0]`. Each weak function has `actual_accepted=true`
and a `wrong_result` finding. The contract also accepts both forbidden results.
The minimum returns 100 and its contract rejects both alternatives. All seven
edits to the minimum have witnesses in `mutations[].differences`. Examples
can distinguish every edit and still expose a bug in the original.

Try the same minimum with [one incomplete example](partial.json) and
then without any examples.

```sh
cargo verificable challenge --examples demo/challenge/partial.json demo/challenge/minimum.rs
cargo verificable challenge --json demo/challenge/minimum.rs
```

The first run exits 5. The reviewer rejects overpayment but never checks
underpayment. Relaxing equality to `<=` survives. Its witness shows that a
payment and request of 1 could now return 0. Review whether to forbid that
answer. The second run exits 8 with `missing_oracle` and zero survivors.

## Supply an independent review

Keep reviewed examples outside proposed changes. Choose an exact answer and
wrong alternatives before looking at the body. For [credit](boundary.rs),
customers can use amounts 1 through 100. Use [boundary.json](boundary.json)
to check both ends of that range.

```json
{
  "parameters": ["x"],
  "allowed": [
    {"inputs": [1], "expected": 1, "forbidden": [0]},
    {"inputs": [100], "expected": 100, "forbidden": [99, 101]}
  ],
  "rejected": [[0], [101]]
}
```

- List the argument names and values in declaration order. Use JSON booleans
  and unsigned integers within the Rust ranges. Preserve all 64 bits in
  readers and editors. Each input may occur only once.
- An allowed input must pass `requires`. Its exact `expected` output must
  pass `ensures`. Optional `forbidden` outputs must fail it. These negative
  cases can test values the body never returns.
- A rejected input must fail `requires`. If the function must handle an
  input and return `false`, put it in `allowed` with `"expected": false`.
  The command skips the body for rejected or excluded inputs.

```sh
cargo verificable challenge --json --examples demo/challenge/boundary.json demo/challenge/boundary.rs
cargo verificable challenge --json demo/challenge/impossible.rs
```

The first command exits 5. The implication `!(x == 0) || r == 1` is a
tautology under the precondition. No admitted input reaches its right side.
Dropping that conjunct is equivalent. Tightening `x <= 100` to `x < 100`
loses a previously valid input. Find `lost_allowed_input` with `inputs=[100]`,
`before=true` and `after=false`. Removing the lower bound admits the rejected
input 0. Each completed valid edit lists the before and after domains for
the reviewed cases.

The second command exits 8. Exhaustive byte arithmetic rules out
`x <= 127 && x * 2 == 7`. With a `u32` instead, the bounded search finds no
witness and leaves the question open. Removing the guard would overflow
for some inputs. An impossible, unsafe or unresolved original precondition
stops the challenge before any edit.

## Read the evidence

The command rechecks one edit at a time in a disposable memory copy.
It can drop a conjunct or a single precondition, relax a strict comparison
or equality, replace the postcondition with `true`, tighten an input
comparison or exclude an argument's minimum or maximum. For a strict
bound against a literal it can move the bound in by one, such as
`x < 255` to `x < 254`. Comparison edits apply to positive top-level
conjuncts. No file is written.
To reproduce an edit, replace the original UTF-8 bytes in `[start, end)`
with `after`. Check `before` and the source and examples SHA-256 digests.
Reports may contain private contracts and examples.

`original.checks` records the path and truth value queried for each predicate,
clause and guard. The scalar checker treats the result as an independent
input. It follows the short circuits in `&&`, `||` and both arms of `if`.
A `tautology` cannot be false on its reachable path. An `unreachable_guard`
has no assignment reaching that branch. `impossible_result` means no
permitted input and result can satisfy the postcondition.

| Mutation status | Evidence |
| --- | --- |
| `detected` | A reviewed input, expected result or forbidden result changes acceptance. Check the direction. |
| `survived` | A concrete difference exists, but the applicable reviewed examples miss it. Review the witness and the requirement. |
| `equivalent` | The supported analysis rules out a difference on the checked domain. |
| `missing_oracle` | No applicable reviewed examples were available. |
| `invalid_edit` | The copy fails validation, has an empty domain or introduces undefined contract arithmetic. |
| `bounded` | The search did not settle the question. |
| `unsupported` | The checker cannot interpret the expression or evidence. |
| `timeout` | The shared time budget expired. Unstarted edits count as `not_run`. |

`analysis.witness` describes a semantic difference. It does not supply a
business rule. Only independent observations enter `differences`. The original
example findings, unreachable branches and edit counts are separate in
`summary`. `implementation_mutation_score` is always null. Use
`cargo verificable mutate` to measure implementation mutations.

Exit 0 requires a complete challenge with no findings and every
non-equivalent edit detected. Equivalence alone does not require review.
Exit 5 requests review. Exit 8 signals incomplete analysis or a
missing oracle, 2 signals invalid input and 124 signals a timeout.
`--timeout SECONDS` defaults to 30 and accepts 1 through 86400. The command
checks the shared deadline between bounded scans.

## Scope and reproduction

Select one closed, single-expression free function with an explicit
`hax_lib::ensures`, an optional `requires` and by-value `bool`, `u8`, `u16`,
`u32` or `u64` arguments and return. Calls, local bindings, methods, references,
casts and loops are outside this command. Limits include 2 MiB per file,
32 KiB per selected function, 16 arguments, 16 top-level conjuncts per
predicate, 128 checks, 256 reviewed inputs and 512 forbidden outputs.
The same expression and search limits as `scan` also apply to derived queries.

`actual` is the scalar model's evaluation of the original body with typed
input literals. Challenge uses the Rust-side checker behind `scan`. It
executes no user code and runs neither Lean nor PBT. It cannot verify a
function or certify the reviewer's rule.

With Python 3 and the matching CLI on PATH, run the offline demo. Add
`--proofs` only with trusted inputs and the proof tools installed. That
mode runs real extraction, Lean and property tests and can download
dependencies.

```sh
python3 demo/challenge/reproduce.py
python3 demo/challenge/reproduce.py --proofs
```

The controls run with `--fresh` and result reuse disabled. Lean replays both
weak refunds, the minimum and the credit contract. Each weak refund passes
1,000 property tests. The script replaces only the two cap attributes in
a temporary copy with the exact minimum contract. Both proofs then leave
open goals. Separate PBT runs reproduce the zero refund at `(1, 1)` and
the full refund at `(1, 0)`. An open proof alone supplies no counterexample.
