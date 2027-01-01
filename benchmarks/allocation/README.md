# One allocation policy on Tokio and sim

Two workers read the same free slot. Worker 9 commits, loses the reply
and retries. Worker 7 also tries to commit its old snapshot. If the store
ignores the version, both writes succeed. The final row can look plausible
even though two grants were issued. [Replay this failure](raw/overwrite.case)
in seven decisions.

The [controller](../../examples/allocation/controller.rs), [frame codec](../../examples/allocation/wire.rs)
and [checks](../../examples/allocation/spec.rs) run unchanged across the two
runtimes. This is the experiment for [#28](https://github.com/gosuda/verificable/issues/28).
The [#36 experiment](../turmoil/README.md) needed 114 TCP paths for three
first-reply outcomes that took three message paths. Here we use
[small streams](../../src/testing/sim/stream.rs) to choose byte boundaries
directly. The two experiments have different workloads.

## Reproduce

Run these commands from the checkout with the locked dependencies cached.
The `tokio` feature enables the example. The live checks need IPv4 loopback.
The raw measurements and recordings ship in the checkout.

```sh
cargo test --locked --features tokio --test sim_stream --test sim_stream_allocation
cargo run --locked --quiet --features tokio --example allocation
cargo run --locked --quiet --features tokio --example allocation -- run 42
for name in overwrite short; do
    file="benchmarks/allocation/raw/$name.case"
    cargo run --locked --quiet --features tokio --example allocation -- replay "$name" "$file"
    cargo run --locked --quiet --features tokio --example allocation -- retry "$name" "$file"
    cargo run --locked --quiet --features tokio --example allocation -- record "$name"
done
python3 -I benchmarks/allocation/measure.py --check
```

The default seed is 28. A comparison fails on an unexpected error, missing
negative control, incomplete search or mismatch. `record` prints a fresh
`cases-v1` recording. A successful `replay` confirms the **failure** of
the broken version. These exit codes belong to the example.

[measure.py](measure.py) requires Python 3.9+, Git and matching Rust and
Cargo binaries on PATH. It builds offline in a fresh temporary directory,
runs the direct Tokio baseline, checks the recordings byte for byte and
times separate processes. Without `--check` it prints a fresh JSON report.
With `--check` it also compares source hashes, line counts, search results
and replays against [the reference run](raw/results.json). Wall times and
live retries may vary.

## What has to agree

* Workers 7 and 9 must both read version 0 before either writes. Either
  may win. The winner receives version 1. The other commit must conflict,
  then the same request must see a busy slot. One input delivers the first
  successful reply. The other loses it after commit.
* On conflict or a missing reply, wait 1 ms and resend the identical
  request once. A second conflict reaches the caller. A missing second
  reply is an error. A successful request ID remembers the request and its
  receipt. Reusing the ID for a different operation is rejected.
* Release version 1, grant the challenger version 3, then try both the
  old release and the wrong owner with the current version. Repeat the
  original grant and release IDs. They must return their original receipts
  without changing ownership. Release version 3 and grant the first worker
  version 5. Its old release must still fail.
* The oracle lists the expected attempts, replies and all five committed
  snapshots, including the accumulated receipts. It checks the final row
  separately. It never calls the decision function to predict a result.
  It counts commits before the first release so an overwritten grant cannot
  hide behind a single owner field. Each worker wins on some message paths.

Compare replies, versions, ownership, conflicts, lost replies and attempt
counts by role. The first two counts refer to the winning and losing claim
IDs, followed by IDs 3 through 9. Worker identity, poll order, wall time,
OS ports, segmentation and the particular close or reset may differ.

## What changed at the boundary

[port.diff](port.diff) is the complete application diff against a direct
Tokio version of **this example**. The measurement reverses it on temporary
copies, compiles them with the same Tokio library and runs a lost-reply
[smoke test](direct.rs). The example was written for this experiment.
The figures measure this port and make no estimate of engineering hours.

| Source | Direct lines | Shared lines | Added | Removed |
| --- | ---: | ---: | ---: | ---: |
| Controller | 88 | 102 | 17 | 3 |
| Frame codec | 70 | 70 | 3 | 3 |

The controller takes a clock with `sleep`, a transport with `send` and a
store with `load` and `compare_exchange`. Its decision function did not
change. The codec changed an import and two declarations for one type
parameter, `Frames<S>`. The parser bodies did not change. Each four-byte
request carries ID, worker, operation and version. Each reply uses two
bytes. A truncated frame or malformed tag is an error. EOF or reset before
the first reply byte counts as a lost reply.

Physical lines include comments and blanks. The [service](../../examples/allocation/service.rs)
uses 169 lines for the two stores and clocks, rendezvous, whole-message
transport, fault and history. The [stream adapter](../../examples/allocation/connections.rs)
adds 138 lines including the deliberately broken parser. The shared
scenario and specification use 178 lines. The example driver and
measurement code use 291 Rust lines. The reusable stream module uses
306 lines including its documentation. The baseline smoke test and
regression tests are separate.

## How much splitting costs

Each request gets a new connection on the service's listener. The test
serializes pairing a client with the accepted endpoint. It releases the
listener lock before reading the request or accessing the store. The real
service uses loopback TCP, a Tokio mutex and a current-thread runtime.
The controlled store uses a local cell. The message adapter uses Tokio
oneshots in both environments. Biased joins fix the polling order within
a task. The simulator schedules the competing workers separately.

A simulated connection buffers four bytes per direction. After the first
successful commit with a lost reply, the scheduler chooses a reset or a
server write shutdown. Live TCP uses write shutdown. For request 4 only,
let the scheduler cap the first write and first read. One cut offers a
two-byte write and a one-byte read. Three cuts offer 1, 2 or 3 bytes on
each operation. Full transfers remain available. The retry and other
frames add no split choices.

The connection can stall before the write. In that case the parser waits
with bytes queued until a recorded resume. Otherwise the client can close
its write half and still read the reply. The scheduler records the offered
actions and the selected branch, including forced choices. Ordinary byte
transfers add observations. The [stream tests](../../tests/sim_stream.rs)
also check backpressure, cancellation, held EOF and reset of waiting I/O.

| First successful reply | Messages | Stream, no cuts | One cut each | Three cuts each |
| --- | ---: | ---: | ---: | ---: |
| Delivered | 4 | 6 | 24 | 96 |
| Lost | 36 | 216 | 864 | 3,456 |

All 4,702 correct paths passed per trial. The [#22 limits](../../ci/schedules.py)
allow 4,096 systematic paths, 128 extra samples and 256 decisions per
path, separately per input and configuration. Each tree finished before
sampling, so seeds 0, 1, 7, 42 and 2026 gave identical results. The raw
report stores the common counts once. Including negative controls, each
trial executed 5,427 paths and 101,070 decisions. These counts describe
the model's choices and give no estimate of production failure rates.

## Exact replay and input-only retry

Both negative controls use the lost-reply input. The bad store overwrites
a stale version in simulation. The [one-read server](raw/short.case) assumes
four bytes arrive in a single read. Its first depth-first failure took
17 decisions. The shortest took 16. In that recording worker 9 commits,
worker 7 conflicts, the server resets, and both clients retry. After the
release, a full write of `[4, 7, 0, 0]` reaches the server. Its first read
returns just `[4]`. The correct parser uses `read_exact`.

| Control | Failures / paths | Shortest decisions | States | Record once | Replay median | Tokio retry median |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Overwrite | 5 / 5 | 7 | 9 | 91.26 ms | 3.75 ms | 6.51 ms |
| One read | 288 / 720 | 16 | 18 | 118.72 ms | 3.43 ms | 7.28 ms |

[Recording](../../examples/allocation/experiment.rs) first counts the
lengths of **all** failures for that fixed input and fault menu. Separately
it starts with two round-robin paths at seed 28 and allows 512 shrink
attempts. It requires the recorded length to equal the observed minimum
and replays the result. Shrinking alone does not establish a minimum.
Replay checks model, input, runnable sets, choices, events, observations
and terminal error. Only use trusted recordings. They include request bytes.

`retry` passes only the saved input to fresh Tokio. The live store checks
the version. The real one-read server may or may not see a short read.
All five input retries passed for each control on this machine. No live
schedule was reproduced.

The reference run used macOS 26.5.1 arm64, Rust and Cargo 1.100.1,
Tokio 1.55.1 and the checkout based on `8ba22e1` with these source files.
Rust and Cargo 1.89.0 reproduced the counts at seed 28 and both recordings
byte for byte with the same lockfile.
Setup took 24.55 s for a clean unoptimized build with cached dependencies
and two jobs. A full trial took 678.42 ms median. Timings include process
startup. Recording includes search, shrinking and confirmation. Replay and
retry each use five fresh processes. The scenario timeout is two seconds
on the corresponding clock. The outer process limit is 15 s per trial.
No trial timed out. The script applies the 256 MiB address-space cap on
Linux with `prlimit`. macOS ran without that cap.

## Limits

This model covers one slot, one atomic versioned row and a fixed history.
The byte-sized version refuses to wrap. There is no durability, crash
recovery or multi-key transaction. The simulator controls task polls,
virtual timers and explicit stream choices. Blocking calls, filesystem
effects, OS scheduling, real network behavior and external services escape
control. A poll that never returns can defeat a virtual timeout. Keep real
I/O and the recording file reads outside simulation.

For a controller written in another language, this Rust code tests a
model. Share the request vectors and expected histories with the actual
service and compare its replies and stored versions independently. These
tests cannot establish that another implementation has the same retry,
framing or storage semantics.
