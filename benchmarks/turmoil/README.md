# Driving turmoil-net with Verificable

**For [#28](https://github.com/gosuda/verificable/issues/28), use small
listener and stream types inside `sim`.** The released socket shim works
without a Tokio runtime. In the refund test, TCP took 114 paths to cover
three outcomes for the first reply. The message model took three. A stream
model that exposes read boundaries, partial writes, resets and stalls
directly would let the search spend its budget on those operations.
Use turmoil separately when the behavior of a TCP stack or a multi-host
Tokio service matters.

This is the experiment for [#36](https://github.com/gosuda/verificable/issues/36).
It has its own [workspace](Cargo.toml) and [lockfile](Cargo.lock). Neither
turmoil crate is a dependency of the Verificable package.

## Reproduce

From a checkout with Rust and Cargo, run the following commands. The tests
compare a fresh search with the [raw counts](raw/results.json) and replay
the [saved failure](raw/refund.case).

```sh
cd benchmarks/turmoil
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
cargo run --locked --quiet
cargo run --locked --quiet -- replay raw/refund.case
cargo run --locked --quiet -- record
```

The first run prints JSON. Replay consumes a trusted `cases-v1` recording
without drawing a schedule. The last command prints a fresh recording.
A zero exit means the benchmark command succeeded. A reproduced duplicate
refund is still a failure of the broken store. These are bounded Rust tests.
They make no proof claim and do not change Verificable CLI exit codes.

The reference run used macOS 26.5.1 on aarch64, Rust/Cargo 1.100.1 and
Tokio 1.55.1 for its traits and types.
Rust/Cargo 1.89.0 produced byte-identical JSON and case data with the
same lockfile. The filesystem probe requires Unix because the release
imports [`std::os::fd`](https://github.com/tokio-rs/turmoil/blob/489989469b83d1fbe96c49847a30e57f098ecf22/crates/turmoil-fs/src/lib.rs#L48)
unconditionally. Other targets report that probe as `unsupported`.
The checked-in filesystem draws are for 64-bit Unix. No Windows or Linux
execution is claimed here.

## One refund, two transports

The [shared store](src/main.rs) starts at 100. Request 7 refunds 30.
The correct store remembers the ID. The broken store always debits.
After each commit we require 70, even if the client already has a receipt.
Both clients retry the same request once after five ticks without a reply.
A second timeout ends the attempt without a receipt.

* [Whole messages](src/messages.rs) use `network::Protocol` and
  `network::Simulation`. Each hop takes one tick, three ticks with
  delay, or gets dropped. The scheduler drains pending events, including
  stale timers, until a failure or completion.
* [TCP](src/tcp.rs) uses one `TcpListener`, one connection between two
  hosts, and two `sim::spawn` tasks. Each request and reply is a two-byte
  frame read with `read_exact` and sent with `write_all`. These are
  [turmoil-net sockets](https://docs.rs/turmoil-net/0.1.0/turmoil_net/),
  with Tokio I/O traits. The root rejects an active Tokio runtime using
  `Handle::try_current`. No host OS socket, Tokio executor or wall clock
  participates. Connect has its own five-tick deadline.
* The pump wakes every virtual millisecond. It releases due packets in
  insertion order, calls `egress_all` once and checks that no rule overrode
  `Verdict::Pass`. Every emitted packet gets a recorded `sim::select!`
  choice. Ready branches 0, 1 and 2 mean deliver now, queue for two extra
  ticks and drop. A constrained packet still has one recorded branch.
  After a client result or server error the pump stops and joins the
  endpoints, cancelling a still-waiting peer. The trace includes the number
  of delayed packets left and both socket tables before cancellation.

`FirstReply` varies only the first response message or the first server
data segment. All other sends, including retransmissions, are delivered.
`EverySend` offers all three outcomes for every message or segment,
including handshake packets and ACKs. The same business input, fault menu,
retry policy, seed 36 and budgets apply to each pair. TCP can recover
dropped bytes and a late receipt can race a retry. The message model
discards a dropped message permanently. The two search trees need not
match.

## What the search found

Limits below are depth-first paths / additional samples / decisions per
path. Decisions include forced moves. The server stops at the first
duplicate debit. Counts include failed paths and repeated samples.
They cannot estimate failure probability.

| First reply, broken store | Message paths finished | TCP paths finished | Result |
| --- | ---: | ---: | --- |
| 64 / 16 / 16 | 3 | 0 | TCP hit the step limit on its first path. |
| 4 / 0 / 256 | 3 | 4 | TCP ran out of paths before the first failure. |
| 4096 / 128 / 256 | 3 | 114 | Both exhaustive. One message path and 90 TCP paths debited twice. |

At the largest limit, the first message failure took **7 decisions on path
3**. TCP took **44 decisions on path 5**. Total decisions were 19 and
4,720 respectively. With deduplication, all 3 message paths and all 114
TCP paths completed with the correct receipt, in 22 and 4,990 decisions.
Neither smaller TCP run establishes safety.

**The default TCP configuration missed the bug.** With the
[default retransmission threshold](https://github.com/tokio-rs/turmoil/blob/05ef7cc8a0cfbea4c0a358df5b7d8c8bd963d3ed/crates/turmoil-net/src/kernel/mod.rs#L42-L55)
of three egress passes, the broken store completed all 30 first-reply paths
without a duplicate (64 / 16 / 256). TCP recovered the lost bytes at
tick 5, ahead of the deadline at tick 7. The paired runs use six passes
to allow the five-tick application deadline to fire. This is a counter in the
[simulated stack](https://github.com/tokio-rs/turmoil/blob/05ef7cc8a0cfbea4c0a358df5b7d8c8bd963d3ed/crates/turmoil-net/src/kernel/tcp.rs#L1107-L1165).
It does not represent a physical TCP retransmission timeout.

| Every send, 64 / 16 / 256 | Paths | Clean receipts | Duplicates | Connect timeouts | No receipt | Retry pending |
| --- | ---: | ---: | ---: | ---: | ---: | ---: |
| Messages, broken | 20 | 7 | 7 | 0 | 6 | 0 |
| Messages, correct | 34 | 22 | 0 | 0 | 12 | 0 |
| TCP, broken | 80 | 11 | 49 | 7 | 3 | 10 |
| TCP, correct | 80 | 60 | 0 | 7 | 3 | 10 |

Both message searches exhausted the tree. Each TCP search sampled after 64
paths, with two round robins and 14 seeded draws that may repeat earlier
paths. A late receipt before the server processed a retry left that retry
unresolved at the cutoff. It counts separately from clean receipts, as do
both kinds of timeout. Unexpected I/O errors, panics and divergent searches
fail the benchmark. Empty, blocked and limited searches never count as
exhaustive.

## Replay and isolation

In the saved TCP failure the client writes `[7, 30]` at tick 2. The server
commits 70 at tick 3. Branch 2 drops packet 6 at tick 4. At tick 7 the
client times out and writes the same request. At tick 8 a TCP retransmission
delivers the original receipt and the server debits again, leaving 40.

`Failure::replay_for` checks the model and input, every runnable set and
choice, all 46 states (before and after setup, then after each decision)
and the terminal error. States include virtual time, task and timer events,
packet headers and bytes, routing decisions, releases, commits and receipts.
The [tests](src/tests.rs) change an intermediate observation while keeping
the last state intact, change the input and change the available choices.
Each replay is rejected.

The installed network and current host are thread-local. A task must select
its host on **every poll and drop**. The guard must outlive sockets in
cancelled tasks. Each path constructs a new network, queue, runtime and
store. Interrupting replay at every proper prefix, checking DNS cleanup,
then replaying and recording again on the same thread showed no state leak.
This checks the observed surface only. Host insertion order, same-pass
packet order, port and sequence allocation, segmentation, ACK generation,
retransmission counters and the cutoff are fixed by the stack or harness.
The scheduler cannot branch on those internal operations. Socket teardown
traffic after the cutoff is outside the experiment.

## Filesystem choices

The [Unix probe](src/filesystem.rs) uses the released `turmoil-fs` standard
I/O shim. Its synchronous calls never suspend for a scheduler choice.

* Before each of two writes, `sim` chooses whether to set the host's
  `io_error_probability` to zero or one. The four paths produced `AB`,
  `A`, `B` and an empty file. Each injected error and the actual contents
  are checked.
* After syncing an empty file and its parent directory, write `AB` once
  with one-byte blocks and crash before sync. The same single scheduled
  poll leaves an empty file at filesystem seed 0, `AB` at 1 and `A` at
  8. A matching schedule alone can miss this difference.
* The public but [explicitly unstable context](https://github.com/tokio-rs/turmoil/blob/489989469b83d1fbe96c49847a30e57f098ecf22/crates/turmoil-fs/src/lib.rs#L133-L158)
  exposes the [host RNG](https://github.com/tokio-rs/turmoil/blob/489989469b83d1fbe96c49847a30e57f098ecf22/crates/turmoil-fs/src/lib.rs#L899-L909).
  Choosing a replacement generator seeded with 0, 8 or 1 just before
  `crash` reproduced the three prefixes. This controls one operation in
  the locked example. It depends on the RNG algorithm and draw order and
  gives no general per-block scheduling guarantee.

## Versions and dependency cost

The probes ran against the standalone registry releases. We compared
their source revisions with the issue's
[pinned tree](https://github.com/tokio-rs/turmoil/tree/5388c6a008a2950c87f1e4f0339f5038236b9a1e).
The pin retained the same three version numbers despite API changes.

| Source | What was checked |
| --- | --- |
| [Verificable 0.6.0](https://github.com/gosuda/verificable/tree/e03d7fc4528faccdd77fe4e85f11dfae04ace32f) | The original experiment used this version with `tokio`. The local 0.7.0 build reproduced its counts and recording. The issue used [0.5.0](https://github.com/gosuda/verificable/tree/c011cfca0fbda792647f572368a96d856e0bbf0b). The `sim`, message and case implementations and the bounded scheduler loop were unchanged between these tags. |
| [turmoil-net 0.1.0](https://github.com/tokio-rs/turmoil/tree/05ef7cc8a0cfbea4c0a358df5b7d8c8bd963d3ed/crates/turmoil-net) | The release has `EnterGuard::egress_all`, `evaluate` and `deliver`. The [pinned Net API](https://github.com/tokio-rs/turmoil/blob/5388c6a008a2950c87f1e4f0339f5038236b9a1e/crates/turmoil-net/src/lib.rs#L115-L157) also has per-host `egress` and `deliver_to`. |
| [turmoil-fs 0.1.0](https://github.com/tokio-rs/turmoil/tree/489989469b83d1fbe96c49847a30e57f098ecf22/crates/turmoil-fs) | Both the release and [pinned source](https://github.com/tokio-rs/turmoil/blob/5388c6a008a2950c87f1e4f0339f5038236b9a1e/crates/turmoil-fs/src/lib.rs#L769-L829) seed a generator per host and expose it on `FsState`. |
| [turmoil 0.7.2](https://docs.rs/turmoil/0.7.2/turmoil/) | Source comparison only. The [release](https://github.com/tokio-rs/turmoil/blob/4709a564ed8908b2dec57bbe993757ec0d25fa6f/src/builder.rs#L184-L213) provides `rng_seed`, defaults to OS randomness, runs Tokio per host and has its own `unstable-fs` implementation. The pin adds [`build_with_rng`](https://github.com/tokio-rs/turmoil/blob/5388c6a008a2950c87f1e4f0339f5038236b9a1e/crates/turmoil/src/builder.rs#L207-L227). Its [world](https://github.com/tokio-rs/turmoil/blob/5388c6a008a2950c87f1e4f0339f5038236b9a1e/crates/turmoil/src/world.rs#L231-L245) takes one draw to seed each host filesystem. |

In 0.7.2, filesystem calls use the [world RNG or a worker's thread RNG](https://github.com/tokio-rs/turmoil/blob/4709a564ed8908b2dec57bbe993757ec0d25fa6f/src/fs/mod.rs#L196-L234).
The pinned per-host seeding behavior does not apply to that release.

Neither 0.1.0 crate declares `rust-version`. The tested lock supports
Verificable's 1.89 floor on this host. Future releases and other targets
need separate checks. Both packages declare [MIT](https://github.com/tokio-rs/turmoil/blob/5388c6a008a2950c87f1e4f0339f5038236b9a1e/LICENSE).
Retain the copyright and permission notice when distributing copies or
substantial portions. This experiment uses the published APIs.

On the reference host Cargo counted 51 normal/build package versions for
Verificable with `tokio` and 73 for this workspace, including the experiment
binary. The `turmoil-net` and `turmoil-fs` subtrees contained 15 and 29
respectively, with overlapping dependencies and unified features. The
socket layer enables Tokio networking and I/O utilities even under `sim`.
An optional dependency could isolate some build cost but would still couple
replay to changing 0.1 APIs and packet behavior. Keeping the experiment
separate preserves the smaller search for the refund case.

Run this count from the repository root.

```sh
count_packages() {
    cargo tree --locked -e normal,build --prefix none --format '{p}' "$@" |
        awk '{print $1, $2}' | sort -u | wc -l
}
count_packages --features tokio
manifest=benchmarks/turmoil/Cargo.toml
count_packages --manifest-path "$manifest"
count_packages --manifest-path "$manifest" -p turmoil-net
count_packages --manifest-path "$manifest" -p turmoil-fs
```
