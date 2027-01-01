use super::Log;
use crate::testing::sim;
use serde::{Deserialize, Serialize};
use std::num::NonZeroUsize;

/// How a simulated crash treats unsynced writes.
///
/// Each nonempty write starts a new sequence of blocks at its own offset.
/// A short final block counts as one. Surviving prefixes keep their original
/// offsets. Gaps past the old end read as zero bytes. The file ends at the
/// last surviving byte or the old end, whichever is later.
///
/// Only the scheduler chooses the prefixes. For one isolated crash with
/// `b_i` blocks per write, the number of paths is the product of `b_i + 1`.
/// Different choices can produce the same final bytes. Large writes may
/// need several decisions to keep each runnable set small.
///
/// With [`Cases`](crate::testing::cases::Cases), completed samples after a
/// truncated search give `Status::Sampled`. Disabling samples with paths
/// left to visit gives `Interruption::PathLimit`. A path that runs out of
/// decisions gives `Interruption::StepLimit`. Neither interruption passes.
/// Keep recordings private since they contain the actual bytes.
///
/// With one task, one fixed input and the default 4096 systematic paths,
/// 128 additional samples and 256 decisions per path, seed zero gives
/// the following counts. The two round robins count as samples.
///
/// | Writes | Blocks per write | Possible | Paths tried | Samples | Distinct images |
/// | ---: | ---: | ---: | ---: | ---: | ---: |
/// | 2 | 2 | 9 | 9 | 0 | 9 |
/// | 7 | 2 | 2187 | 2187 | 0 | 2187 |
/// | 8 | 2 | 6561 | 4224 | 128 | 4135 |
/// | 12 | 1 | 4096 | 4096 | 0 | 4096 |
/// | 13 | 1 | 8192 | 4224 | 128 | 4160 |
///
/// Run `cargo run --locked --features tokio --example storage_crash_paths`
/// to repeat these counts and compare the smaller batch limits.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Crash {
    /// Discard all unsynced writes without scheduling a choice.
    #[default]
    LoseAll,
    /// Keep zero through all blocks of each write independently.
    /// The argument is the number of bytes per block.
    Blocks(NonZeroUsize),
}

impl Crash {
    pub(super) async fn apply(self, image: &mut Vec<u8>, offset: usize, bytes: &[u8]) {
        let keep = match self {
            Self::LoseAll => 0,
            Self::Blocks(size) => {
                let blocks = bytes.len().div_ceil(size.get());
                prefix(blocks + 1)
                    .await
                    .saturating_mul(size.get())
                    .min(bytes.len())
            }
        };
        sim::observe(format!(
            "storage write offset={offset} bytes={bytes:?} kept={keep}"
        ));
        if keep > 0 {
            let end = offset + keep;
            image.resize(image.len().max(end), 0);
            image[offset..end].copy_from_slice(&bytes[..keep]);
        }
    }
}

// A choice allocates a Step for every alternative. Split a large range
// into disjoint groups, then refine the selected group down to one count.
async fn prefix(mut count: usize) -> usize {
    const WIDTH: usize = 256;
    let mut first = 0;
    while count > WIDTH {
        let width = count.div_ceil(WIDTH);
        let skip = sim::choose(count.div_ceil(width)).await * width;
        first += skip;
        count = width.min(count - skip);
    }
    if count == 1 {
        first
    } else {
        first + sim::choose(count).await
    }
}

impl Log {
    /// Crash inside a [simulated task](sim::Runtime). Pass the returned
    /// bytes to [`Log::restart`]. Case replay with [`sim::Runtime::state`]
    /// checks the policy, writes, chosen prefix lengths and exact image.
    /// [`Log::crash`] still loses all pending writes without recording events.
    ///
    /// ```
    /// use std::num::NonZeroUsize;
    /// use verificable::testing::{
    ///     cases::{Cases, Status}, fault::Plan, sim, storage::{Crash, Log},
    /// };
    ///
    /// let report = Cases::fixed([()]).check("prefix-v1", |_| sim::Runtime::new(async {
    ///     let mut log = Log::default();
    ///     let mut faults = Plan::new().sim_injector().unwrap();
    ///     log.append(&mut faults, "write", b"AB").unwrap();
    ///     let image = log.crash_with(Crash::Blocks(NonZeroUsize::MIN)).await;
    ///     assert!(b"AB".starts_with(&image));
    ///     faults.finish().unwrap();
    ///     Ok(())
    /// }), sim::Runtime::state);
    /// assert_eq!((report.status, report.paths), (Status::Passed, 3));
    /// ```
    pub async fn crash_with(mut self, crash: Crash) -> Vec<u8> {
        sim::observe(format!("storage log crash {crash:?}"));
        let base = self.durable.len();
        let mut start = 0;
        for length in self.lengths {
            let end = start + length;
            crash
                .apply(&mut self.durable, base + start, &self.pending[start..end])
                .await;
            start = end;
        }
        sim::observe(format!("storage log recovered {:?}", self.durable));
        self.durable
    }
}
