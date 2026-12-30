use super::*;

struct Workers {
    left: [u8; 3],
    forbidden: Option<usize>,
}

impl Model for Workers {
    type Id = usize;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<usize>> {
        (self.left != [0; 3]).then(|| (0..3).filter(|&i| self.left[i] > 0).collect())
    }

    fn step(&mut self, id: usize) -> Result<(), Self::Failure> {
        let first = self.left == [3; 3];
        self.left[id] -= 1;
        if first && self.forbidden == Some(id) {
            Err("forbidden first worker")
        } else {
            Ok(())
        }
    }
}

fn workers(forbidden: Option<usize>) -> Workers {
    Workers {
        left: [3; 3],
        forbidden,
    }
}

#[test]
fn a_reverse_round_robin_still_reaches_worker_two_under_pressure() {
    for (n, dfs) in [(38, 54), (39, 52), (40, 51)] {
        let batch = Cases::fixed(vec![(); n]).prepare();
        let start = |_: &()| workers(Some(2));
        let observe = |w: &Workers| w.left;
        assert!(batch.plans().all(|p| {
            p.limits.paths == dfs && p.limits.samples == 13 && p.limits.seeded_sample_limit() == 11
        }));
        let (report, sampling) = batch.check_with_sampling("workers", start, observe);
        assert_eq!(report, batch.check("workers", start, observe));
        assert_eq!(report.status, Status::Failed, "{n} inputs");
        assert_eq!(
            (report.inputs, report.paths, report.samples),
            (1, dfs + 13, 13)
        );
        assert_eq!((sampling.seeded_starts, sampling.seeded_samples), (11, 11));
        let bad = report.first_failure.unwrap();
        assert_eq!(bad.trace()[0].chosen, 2);
        assert_eq!(bad.path_seed(), None);
        bad.replay("workers", start, observe).unwrap();

        let (pass, sampling) = batch.check_with_sampling("all", |_| workers(None), observe);
        assert_eq!(pass.status, Status::Sampled);
        assert_eq!(
            (pass.inputs, pass.paths, pass.samples),
            (n, n * (dfs + 13), n * 13)
        );
        assert_eq!(pass.steps, pass.paths * 9);
        assert_eq!(
            (sampling.seeded_starts, sampling.seeded_samples),
            (n * 11, n * 11)
        );
    }
}

#[test]
fn a_middle_worker_first_needs_a_seeded_order_and_replays_exactly() {
    let check = |seed| {
        let start = |_: &()| workers(Some(1));
        let observe = |w: &Workers| w.left;
        let (report, sampling) = Cases::fixed(vec![(); 40])
            .seed(seed)
            .check_with_sampling("middle", start, observe);
        assert_eq!(report.status, Status::Failed);
        assert_eq!(sampling.seeded_samples, 11);
        let bad = report.first_failure.unwrap();
        assert_eq!(bad.trace()[0].chosen, 1);
        let path_seed = bad.path_seed().unwrap();
        let direct = crate::testing::schedule::run(&mut workers(Some(1)), path_seed, 9);
        assert_eq!(direct.trace, bad.trace());
        bad.replay("middle", start, observe).unwrap();
        (path_seed, report.failures)
    };
    assert_eq!(check(0), check(0));
    assert_ne!(check(0).0, check(42).0);
    assert_ne!(check(0).1, check(42).1);
}

#[test]
fn tiny_budgets_and_explicit_caps_are_respected_for_paths_and_steps() {
    for (paths, samples, capacity, expected) in [
        (64, 16, 1, (1, 0)),
        (64, 16, 3, (3, 0)),
        (64, 16, 4, (1, 3)),
        (64, 16, 10, (7, 3)),
        (64, 16, 80, (64, 16)),
        (64, 16, 100, (64, 16)),
        (64, 0, 10, (10, 0)),
        (64, 1, 10, (9, 1)),
        (64, 2, 10, (8, 2)),
        (1, 64, 10, (1, 9)),
        (3, 9, 8, (2, 6)),
        (0, 9, 2, (0, 2)),
        (0, 9, 8, (0, 8)),
    ] {
        for (max_paths, max_steps) in [(capacity, usize::MAX), (usize::MAX, capacity * 9)] {
            let batch = Cases::fixed([()])
                .with(Config {
                    limits: Limits {
                        paths,
                        samples,
                        steps: 9,
                    },
                    max_paths,
                    max_steps,
                    ..Config::default()
                })
                .prepare();
            let limits = batch.plans().next().unwrap().limits;
            assert_eq!((limits.paths, limits.samples), expected);
            let (report, sampling) =
                batch.check_with_sampling("capped", |_| workers(None), |w| w.left);
            assert_eq!(report.paths, expected.0 + expected.1);
            assert_eq!(report.steps, report.paths * 9);
            assert_eq!(sampling.seeded_samples, expected.1.saturating_sub(2));
            if expected.1 == 0 {
                assert_eq!(report.interruption, Some(Interruption::PathLimit));
            } else {
                assert_eq!(report.status, Status::Sampled);
            }
        }
    }
}

#[test]
fn full_width_limits_preserve_both_caps_without_wrapping() {
    let max = usize::MAX;
    for (paths, samples, expected) in [
        (max, max, (max / 2, max / 2 + 1)),
        (max, 1, (max - 1, 1)),
        (1, max, (1, max - 1)),
    ] {
        let limits = Limits {
            paths,
            samples,
            steps: 1,
        };
        assert_eq!(split_paths(limits, max), expected);
    }
}

#[test]
fn sampled_inputs_restart_round_robin_and_exhaustive_inputs_skip_it() {
    let cases = |samples| {
        Cases::fixed([2, 7, 7]).with(Config {
            limits: Limits {
                paths: 4,
                samples,
                steps: 7,
            },
            ..Config::default()
        })
    };
    let start = |n: &u64| Bits {
        left: *n as usize,
        ..Bits::new(n)
    };
    for samples in 1usize..=5 {
        let (report, sampling) = cases(samples).check_with_sampling("bits", start, Bits::snapshot);
        assert_eq!(report.status, Status::Sampled);
        assert_eq!(
            (report.paths, report.samples),
            (12 + 2 * samples, 2 * samples)
        );
        assert_eq!(sampling.seeded_samples, 2 * samples.saturating_sub(2));
        assert_eq!(sampling.seeded_starts, sampling.seeded_samples);
    }
    let (small, sampling) =
        Cases::fixed(vec![2; 40]).check_with_sampling("bits", start, Bits::snapshot);
    assert_eq!(
        (small.status, small.paths, small.samples),
        (Status::Passed, 160, 0)
    );
    assert_eq!(sampling, Sampling::default());
}
