# One lost reply, two payments

A refund should pay **100 cents once per ID**. The [ordinary test](refund.rs)
passes because the caller gets the first reply and never retries.
What if the store pays and the reply gets lost?

[Watch the 30-second GIF](lost-reply.gif) or play the [asciicast](lost-reply.cast)
in a terminal at least 54 columns wide and 15 rows tall.

```sh
asciinema play demo/asciinema/lost-reply/lost-reply.cast
```

## Reproduce both runs

From the root of the [0.7.0 checkout](https://github.com/gosuda/verificable/tree/v0.7.0),
use Python 3.9 or later and Rust 1.89 or later. This check needs no renderer,
installed Verificable CLI or proof tools.

```sh
python3 demo/asciinema/lost-reply/record.py --check
```

| What ran | Original | With the guard |
| --- | --- | --- |
| `cargo test --locked --lib` | `retry_pays_once` passed | Same test passed |
| `fault --run` with `fail` | Passed | Passed |
| `fault --run` with `lose-response` | `retry_pays_once` failed | Passed |
| Campaign result | `failed`, exit 7 | `tested`, exit 6 |
| Separate `Plan` test, total paid for ID 7 | 100 → **200** cents | 100 → **100** cents |

`fail` stops the first call before it pays. The retry pays once.
`lose-response` lets the first payment go through and drops its reply.
The retry uses the same ID. The original store records the ID but pays again.

**Exit 6 means the selected faults passed the existing assertions.**
The example covers one request and one retry in an in-memory store.
It gives no guarantee about other failures, concurrent calls or crashes.

## Try the fix

From the checkout root, make a disposable Cargo library. These shell
commands use the 0.7.0 CLI on your path. If you work directly from source,
use the `cargo run` command below in place of `cargo verificable`.
Run fault injection only on trusted code with disposable resources.
It runs tests repeatedly in temporary copies.

```sh
repo=$PWD
work=$(mktemp -d)
cargo new --lib --edition 2024 --vcs none "$work/refund"
cp demo/asciinema/lost-reply/refund.rs "$work/refund/src/lib.rs"
cd "$work/refund"
cargo generate-lockfile --offline
cargo test --locked --lib
cargo verificable fault --run --json
```

Expect exit 7. In the temporary `src/lib.rs`, use the return value of
`BTreeSet::insert` to pay only when the ID is new. Leave the test unchanged.

```diff
-        self.seen.insert(id);
-        self.paid += 100;
+        if self.seen.insert(id) {
+            self.paid += 100;
+        }
```

```sh
cargo test --locked --lib
cargo verificable fault --run --json
```

Expect exit 6. See [Inject faults into ordinary Cargo tests](../../../README.md#inject-faults-into-ordinary-cargo-tests)
for the scope, limits and other outcomes. This equivalent command runs
the checkout's CLI from the temporary library.

```sh
cargo run --locked --quiet --manifest-path "$repo/Cargo.toml" --bin cargo-verificable -- fault --run --json
```

## Where the numbers come from

[The recorder](record.py) creates two temporary libraries. It applies just
the diff above to the second copy. It disables result reuse with
`VERIFICABLE_INCREMENTAL=off`, runs each ordinary test, then runs the local
CLI as shown above. The recording shows selected JSON fields, including
the fault names, outcomes, failed test and exit code.

The CLI does **not** report the amounts. After each campaign, the recorder
builds [a separate Rust test](trace.rs) that includes the very same
`src/lib.rs`. It links the checkout's library from `cargo build --locked --lib`.
The example itself has no dependencies.

The test applies `Action::LoseResponse` to the first `Store::refund` call.
It checks that the store recorded ID 7, observes `Error::ResponseLost`,
then retries ID 7 on the same store and gets `Ok(())`. It prints
`store.paid` after each call, checks both outcomes and requires
`finish()` to succeed. The expected amount comes from the ordinary test's
assertion.

## Check or regenerate the recording

`--check` rejects changed results, missing or incomplete injections and
differences between the fresh cast and the saved one. It checks both Rust
files, the cast and the GIF against [SHA256SUMS](SHA256SUMS), normalizing
CRLF in text files. Run the [negative controls](test_record.py) from
the checkout root.

```sh
python3 -B demo/asciinema/lost-reply/test_record.py
```

To rewrite the cast, GIF and checksums, use
[agg 1.9.0](https://github.com/asciinema/agg/releases/tag/v1.9.0) and Menlo,
with DejaVu Sans Mono as a fallback. Different fonts can change the GIF.

```sh
python3 demo/asciinema/lost-reply/record.py
```

The output-only asciicast uses edited timing and source excerpts. It
contains no shell input, environment variables or raw build logs.
Nothing is uploaded.
