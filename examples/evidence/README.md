# Review verification evidence

A scalar refund policy can satisfy its contract while two concurrent calls
both approve the same money. Keep the methods, scopes and failures visible.
One `verificable.evidence.v1` object describes **one saved report**.
Conversion never approves a change.

## Try the refund example

From the repository root, use the independent Python 3 consumer. It needs
only the standard library and the saved JSON.

```sh
python3 -I -B examples/evidence/review.py \
  examples/evidence/fixtures/policy.json examples/evidence/fixtures/pbt.json \
  examples/evidence/fixtures/history.json examples/evidence/fixtures/model.json \
  examples/evidence/fixtures/history-replay.json examples/evidence/fixtures/tokio.json \
  examples/evidence/fixtures/tokio-retry.json \
  examples/evidence/fixtures/mutation.json examples/evidence/fixtures/fault.json
```

The examples ask different questions.

| Record | Evidence | What still needs review |
| --- | --- | --- |
| [Policy](fixtures/policy.json) | Lean closed 10 goals and replayed one theorem for [one sequential refund](../../cases/refund_history.rs). | The contract covers one call. Check the concurrent implementation separately. |
| [Generated inputs](fixtures/pbt.json) | 16 inputs ran in 18 attempts. Two were duplicates. | The test leaves a proof obligation and untried inputs. |
| [History](fixtures/history.json) | Two requests for 7,000 each competed for 10,000. Both succeeded on 6 of 10 controlled paths with a split update. | Investigate the failed invariant. The saved run has a replay token. It does not report a confirmed replay. |
| [History replay](fixtures/history-replay.json) | One path with seven steps reproduced the failure. | The replay checks that path only. Keep the original 6/10 result. |
| [Tokio](fixtures/tokio.json) and [retry](fixtures/tokio-retry.json) | A timeout led to a second credit. Retrying that input passed and left the report incomplete, exit 8. | Neither run controlled which timer won. The first failure still needs investigation. |
| [Model](fixtures/model.json) | The same theorem is explicitly scoped to the sequential model. | Show that the implementation refines the model before applying this conclusion to it. |
| [Mutation](fixtures/mutation.json) | One of two viable edits escaped the Cargo tests. | Exercise an input that distinguishes the missed edit. |
| [Fault](fixtures/fault.json) | Both attempted injections passed at one site. The other site was never reached. | Reach the second site and assess recovery there. |

The consumer prints `REVIEW` for missing identifiers and gaps. Reading
documents side by side does not join them. Use `--join` to require the same
fully identified target. Even a successful join prints separate results.

```sh
python3 -I -B examples/evidence/review.py --join \
  examples/evidence/fixtures/policy.json examples/evidence/fixtures/pbt.json
```

Replacing `pbt.json` with `changed.json`, `model.json` or `history.json`
exits 2. The changed build, different model boundary and missing source
identity each prevent a join. The [truncated record](invalid/truncated.json.txt)
and [unknown major version](invalid/unknown-major.json) also exit 2. A
successful read or compatible join exits 0 even when a target failed.

## Convert a saved report

```sh
cargo verificable evidence --context examples/evidence/contexts/policy.json \
  examples/evidence/native/policy.json > policy.evidence.json
cargo verificable evidence - < examples/evidence/native/check.json > check.evidence.json
python3 -I -B examples/evidence/review.py policy.evidence.json check.evidence.json
```

The adapter accepts the file proof, file or project `test`, `check`,
`inventory`, `mutate` and `fault` JSON reports. Save the original stdout
and process status separately. Output is always JSON. `--json` is optional.
Use `--` before a report name starting with a dash. The CLI accepts one
regular file or `-` for standard input, up to 16 MiB, and an optional regular
context file up to 64 KiB. It rejects a final symlink, duplicate keys, trailing
content, unsupported formats and inconsistent evidence. Exit 0 means
conversion succeeded. Exit 2 means invalid input or arguments. Exit 3
means writing failed. Discard any output after an error.

The native reports and replay tokens keep their original formats.
`report.exit_code` and `report.status` retain the native result.
For example, converting the history exits 0 and its embedded exit code
is 7. Neither the adapter nor the consumer runs Cargo, Lean, replay
commands or shell text from the data. Neither reads paths from the JSON.

## Supply identity without guessing

Use [a context file](contexts/policy.json) for facts that the native report
does not carry. Its required `report_sha256` is the lowercase SHA-256
of the **exact saved report bytes**, including whitespace and the final
newline. An editor or pretty printer changes this binding. The fixtures
use UTF-8 with LF line endings.

| Context field | Meaning |
| --- | --- |
| `project`, `revision` | Public project ID and immutable revision of the reviewed tree. Use `null` for unknown values. |
| `file`, `source_sha256` | Exact file label and SHA-256 of its bytes, captured at verification time. Use a consistent project-relative label. |
| `build_sha256` | Digest of the reviewed build configuration. Include the target triple, profile, features, cfg, toolchain, dependency lock and any relevant flags in a consistent encoding. |
| `requirement`, `model` | Public reference to a reviewed requirement and, when applicable, the model that bounds the result. A model tag limits claims to that model. |
| `record` | Optional opaque label for a locally kept report. Resolve it in a separate trusted index. |
| `tools` | Map of public tool names to versions. The adapter adds native versions when reported. |
| `limits` | Known positive budgets named `cases`, `miri_cases`, `timeout_seconds`, `limit`, `paths`, `steps` or `attempts`. |

`file`, `source_sha256` and `model` apply only to a single file proof
or file test. A shared project label cannot supply an identity for every
file. Context fields other than `report_sha256` are optional. Omit
unknown values. Public labels use 1 to 128 ASCII letters, digits, dots,
underscores, plus signs or hyphens and start with a letter or digit.
The file label is hashed locally. Conflicting reported limits, versions
and inventory build fingerprints are errors. The adapter never infers
identity from the current checkout. A digest binds bytes. It cannot
authenticate a producer, a context declaration or the truth of a report.

## Read the wire format

[schema.json](schema.json) uses JSON Schema draft 2020-12. A reader must
also check the semantic rules below. A structural schema alone cannot
verify a reported theorem or compare two builds.

- `schema` identifies the major version. Reject unknown majors before
  interpreting records. V1 additions may introduce optional fields and new
  tags. Ignore unfamiliar optional fields. Keep unknown methods, statuses
  and producer semantics for review. A change to an existing field's units,
  meaning or required shape needs a new major.
- `producer` identifies the adapter name, version and source language.
  `context.tools` records the reported or declared toolchain. The two
  versions can differ. The Rust adapter understands the native report
  shapes in [native/](native/), including `verificable.check.v1`,
  `verificable.mutate.v1` and scenario protocol 1. Other producers can
  define their own methods. A label such as `verified` from another
  language carries only that producer's meaning.
- `report.sha256` and each unique `pointer` identify the local record.
  The pointer is a JSON Pointer into the original report. The empty string
  denotes the root. Check the digest before local lookup and treat the
  label as data. `report.record_count` must match the nonempty array.
- `report.scope` and `file_verified` retain the original selection and
  file claim when present. A successful function proof leaves the rest of
  the file outside its scope. `incremental` holds reported cache counters,
  including reused theorems and replays performed now. A saved success
  does not establish a fresh run.
- `subject` carries a boundary and mode. For the Rust adapter, `file_id`
  hashes the exact UTF-8 path spelling and `target_id` hashes the exact
  target name or retains a native mutation or fault site ID. Digests are
  lowercase SHA-256. `source_sha256` covers the file bytes. Lines start at
  one. Byte offsets form a zero-based half-open range `[start,end)`.
  Inventory source-set and fault workspace, scope, test inventory and call
  digests keep their native meanings under `fingerprints`. They are not
  substitutes for file contents.
- `settings_sha256` identifies the reported selectors, including available
  scope, edition, strictness, generation mode, seed, coverage request,
  selection, limits and build settings. The adapter hashes compact JSON
  with recursively sorted keys. Treat it as an opaque adapter-specific
  digest. Many native reports omit some options. Supply known build
  settings and budgets separately.
- `null` means unknown or unavailable. Two unknowns never prove identity.
  The sample `--join` accepts standalone Rust `proof` and `test` with one
  fully identified source or model subject. Producer, project, revision,
  requirement, tools, build, scope, model, file, source, edition, target,
  offsets, mode and presence of a precondition must agree. Compare selectors
  and budgets within each command. Cross-command budget units differ.
  A join never merges verdicts
  or extends a proof to a service.

### Interpret each method

Read `status`, `target_status` and `exit_code` at their own levels.
A method may fail before another method times out. A failed batch can
leave individual targets `inconclusive`. A `proof_summary` in a test
report lacks the theorem details of a file proof. Check `reasons`,
`assumptions` and `uncovered`, even for positive results. They contain
public tags. `see_local_record` and `see_local_notes` refer to details kept
in the original. A caller must determine what evidence the requirement
needs. An absent method supplies no result.

For each entry in `denominators` use the **same key** in `counts` as
the numerator. A zero denominator means no rate is defined. A counter
without a denominator is a total. Integers are unsigned 64-bit values.
Readers must retain their precision. Known budgets appear in
`context.limits` or record `limits`. Do not infer a budget from a count.

| Example | Numerator and denominator |
| --- | --- |
| File proof | Replayed theorems out of selected theorems |
| Generated inputs | Executed inputs out of draws, including duplicates and filtered draws |
| Controlled history | Failures out of explored paths |
| Coverage | Covered lines or regions out of measured lines or regions |
| Mutation | Caught or missed edits out of caught plus missed edits. Read selection counts separately. |
| Fault | Tested sites out of eligible sites. Passed injections out of confirmed injections. |

`check` groups use the native method's own units. Avoid summing summaries
and child records or adding pending attempts to interrupted attempts.
A missed mutation remains missed even if an extra observer caught it.
An observed call and a confirmed injection are distinct. A listing,
preview or inventory with exit 0 may have run no checks at all.

### Direct property tests

With `--max-failures`, `--classify` or `--target`, the Rust adapter keeps
one `pbt` record at `/targets/0/methods/0`. For example, the following test
exits 7. Conversion and review each exit 0.

```sh
cargo verificable test --no-examples --pbt --function classify --max-failures 3 \
  --json tests/objectives/inputs.rs > failures.json
cargo verificable evidence failures.json > failures.evidence.json
python3 -IB examples/evidence/review.py failures.evidence.json
```

The eight admitted inputs found three confirmed causes. Two sites
contribute to `counts.function_panicked` and one to `counts.ensures_violated`.
Each confirmed kind appears once in `reasons`. The other possible kinds
are `requires_panicked` and `ensures_panicked`. A panic in `requires` uses
an attempt without admitting an input.

- `limits.max_failures` caps `counts.failures`. Read `counts.unstable`
  and `counts.unconfirmed` separately. Nonzero values add the corresponding
  reason and leave `failure_reproduction` uncovered. A timeout can retain
  earlier confirmations. These totals have no input denominator.
- On a single direct method, `examples_*` counters preserve the optional
  native `examples` summary. A cold run can save failures with zero replays.
  Among the three observation lists, `example_failures`, `example_unstable`
  and `example_unconfirmed` count the respective subsets supplied by
  history alone. Only a historical primary adds `failure_from_example` to
  `reasons`. A saved failure can follow a fresh primary. The same input
  can be unstable on both a new draw and a saved retry. The two observations
  count separately. Only the draw contributes to the distribution.
- A distribution adds `distribution_exhaustive` or `distribution_observed`
  to `assumptions` and `distribution_passed`, `distribution_unmet` or
  `distribution_incomplete` to `reasons`. The last two leave `distribution`
  uncovered. `label_0`, `label_1` and so on follow the native labels array.
  Each reports hits out of admitted inputs. Labels can overlap. The same
  denominator applies to `distribution_undefined`, which counts inputs with
  any undefined label. Read `limits.label_0_min_count` or the pair
  `label_0_min_numerator` and `label_0_min_denominator` when present.
  A complete measurement reports `unmet_labels` out of labels with a
  threshold. For example, 127 hits in 255 inputs miss a minimum of 1/2.
  An incomplete run leaves that verdict open.
- `search_proposals` uses all attempts as its denominator. `search_scored`
  and `search_undefined` divide the passing inputs between defined and
  undefined scores. A missing or undefined score leaves `search_score`
  uncovered. The best observed score cannot establish an optimum.

The settings digest includes the failure limit, reported label names,
thresholds and score expression. Native reports omit label expressions,
so identical settings alone cannot establish identical predicates.

### Replay and privacy

`replay.mode` is `controlled_path` for controlled model, thread and
simulation paths and recorded Shuttle schedules or cancellations.
`decisions` and `observations` indicate the respective fields present
in the local record. `available` concerns the token. `reproduced` and
`outcome` concern the reported retry. These are independent facts.

File input retries, real Tokio and Turmoil use `input_only`. The
registered Tokio property uses `pbt` and Turmoil uses `dst`.
Their schedule is uncontrolled and paths, samples and steps are zero.
A matching failure on retry confirms only what was observed again.
A passing retry leaves the original failure unresolved.

For a direct search, `replay`, `private.input`, `private.order` and
`private.replay` describe the primary confirmed failure only. With
`--include-private`, nonempty `private.failures`, `private.unstable` and
`private.unconfirmed` arrays retain native order. Each observation has
`kind`, `input`, `replay`, `reproduced` and `from_example`. The first
confirmed entry repeats the primary. An unstable or unconfirmed entry
never supplies a primary. The optional `private.search_best` contains
a decimal `score` and the passing input's `replay`. A score can reveal
the input itself. The adapter checks the reported associations and
counts but does not execute or authenticate tokens.

By default, the adapter withholds source text, path and target spellings,
raw diagnostics, raw seeds, generated inputs, traces, observations and
replay tokens. Hashes and counts can still be linkable or guessable.
Use only public context labels. `--include-private` adds available failure
inputs, replay data and confirmed regression inputs under `private`.
Treat both this output and the native reports as confidential.
Traces and user values can contain
arbitrary text. The example consumer skips `private` and reads at most
64 MiB per file. It never treats a report as permission to execute or
reuse a result.

## Fixture provenance and checks

The [native reports](native/) are pretty-printed public examples from
Verificable 0.7.0 at `8ba22e1`. Their inputs and tokens are intentionally
visible. The [v1 projections](fixtures/) use adapter version 0.8.0. To test
a later adapter, compare all fields except the producer version.

- The proof ran with `--function refund --edition 2024` on
  `cases/refund_history.rs`. The PBT run used `test --pbt --function refund
  --cases 16` on that file. Tool labels describe the available toolchain.
  The [contexts](contexts/) demonstrate an external review record.
  `REFUND-1` refers to approving a debit only within the available balance.
  The build labels are illustrative hashes of `refund-demo debug` and
  `refund-demo release`. `changed` and `model` deliberately reuse the
  same proof under different declarations. They are not additional runs.
- A temporary crate registered `scenario(r, Update::Split)` from
  [refund_history.rs](../refund_history.rs) with `sim` and its fixed
  input. The replay used the recorded token. The separate `REFUND-2`
  example concerns one credit per request ID. It registered `real` from
  [tokio_refund.rs](../tokio_refund.rs) with `Policy::EveryAttempt` in
  place of `Policy::OncePerId` and a budget of 32 cases. The timer race
  can produce different outcomes on another run. These temporary crates
  carry no repository revision claim.
- The mutation, fault, check and inventory reports use a separate tiny
  Rust 2024 crate. Its `refund(input: u8)` returns `input.min(1)`. One
  test checks `refund(1) == 1` and ignores the result of `save()`.
  Both `save()` and `never()` return `Ok(())`. The test never calls
  `never()`. Cargo-mutants 27.1.0 proposed replacing the return value
  with zero or one. The test only caught zero. The [combined report](native/check.json)
  retains all five groups under a failed overall result.

Run the integration and consumer tests from a checkout with the CLI
command registered.

```sh
cargo test --locked --test evidence
python3 -I -B -m unittest discover -s examples/evidence
```
