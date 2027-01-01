// cargo run --locked --quiet --features tokio --example storage_crash_paths > benchmarks/storage/paths.csv
//
// One task, one crash, no sync. Each nonzero byte occupies one block, so
// every prefix vector gives different bytes, including any zero-filled gaps.
// Each row uses seed zero with the single-case or batch limits from #22.
// The first two samples use round robin. Samples can repeat earlier paths.

use std::{cell::RefCell, collections::BTreeSet, num::NonZeroUsize, rc::Rc};
use verificable::testing::{
    cases::{Cases, Config, Status},
    fault::Plan,
    sim,
    storage::{Crash, Log},
};

fn measure(writes: u32, blocks: usize, config: Config) {
    let limits = config.limits;
    let images = Rc::new(RefCell::new(BTreeSet::new()));
    let (report, sampling) = Cases::fixed([(writes, blocks)])
        .with(config)
        .seed(0)
        .check_with_sampling(
            "prefixes-v1",
            |&(writes, blocks)| {
                let images = images.clone();
                sim::Runtime::new(async move {
                    let mut log = Log::default();
                    let mut faults = Plan::new().injector().unwrap();
                    for _ in 0..writes {
                        let n = log.append(&mut faults, "write", &vec![1; blocks]).unwrap();
                        assert_eq!(n, blocks);
                    }
                    faults.finish().unwrap();
                    let bytes = log.crash_with(Crash::Blocks(NonZeroUsize::MIN)).await;
                    images.borrow_mut().insert(bytes);
                    Ok(())
                })
            },
            sim::Runtime::state,
        );
    let possible = (blocks + 1).pow(writes);
    let distinct = images.borrow().len();
    let status = if possible <= limits.paths {
        assert_eq!(report.status, Status::Passed);
        assert_eq!(
            (report.paths, report.samples, distinct),
            (possible, 0, possible)
        );
        "passed"
    } else {
        assert_eq!(report.status, Status::Sampled);
        assert_eq!(report.paths, limits.paths + limits.samples);
        assert_eq!(report.samples, limits.samples);
        assert!(distinct >= limits.paths && distinct <= report.paths);
        "sampled"
    };
    assert_eq!(report.steps, report.paths * (2 * writes as usize + 1));
    println!(
        "{writes},{blocks},{possible},{},{},{},{},{},{},{},{distinct},{status}",
        limits.paths,
        limits.samples,
        limits.steps,
        report.paths,
        report.steps,
        report.samples,
        sampling.seeded_samples,
    );
}

fn main() {
    println!(
        "writes,blocks_per_write,possible,dfs_limit,sample_limit,step_limit,paths,steps,samples,seeded_samples,distinct_images,status"
    );
    for config in [Config::single(), Config::default()] {
        for (writes, blocks) in [
            (0, 1),
            (1, 1),
            (2, 1),
            (6, 1),
            (7, 1),
            (12, 1),
            (13, 1),
            (2, 2),
            (3, 2),
            (4, 2),
            (7, 2),
            (8, 2),
            (3, 3),
            (6, 3),
            (7, 3),
            (4, 7),
            (5, 7),
        ] {
            measure(writes, blocks, config);
        }
    }
}
