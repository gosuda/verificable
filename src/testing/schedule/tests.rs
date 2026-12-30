use super::*;

mod lean_control;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Method {
    Mutex,
    Cas,
    LoadStore,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Op {
    Critical,
    Load,
    Store,
    CompareExchange,
}

use Method::*;
use Op::*;
const A: usize = 0;
const B: usize = 1;
const AMOUNT: u64 = 7_000;

#[derive(Debug, PartialEq, Eq)]
struct Refunds {
    method: Method,
    balance: u64,
    read: [Option<u64>; 2],
    result: [Option<bool>; 2],
    retries: usize,
}

impl Refunds {
    fn new(method: Method) -> Self {
        Self {
            method,
            balance: 10_000,
            read: [None; 2],
            result: [None; 2],
            retries: 0,
        }
    }
}

impl Model for Refunds {
    type Id = (usize, Op);
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        let mut ready = vec![];
        for buyer in [B, A] {
            if self.result[buyer].is_none() {
                let op = match (self.method, self.read[buyer]) {
                    (Mutex, _) => Critical,
                    (_, None) => Load,
                    (Cas, _) => CompareExchange,
                    (LoadStore, _) => Store,
                };
                ready.push((buyer, op));
            }
        }
        (!ready.is_empty()).then_some(ready)
    }

    fn step(&mut self, (buyer, op): Self::Id) -> Result<(), Self::Failure> {
        match op {
            Critical | Load if self.balance < AMOUNT => self.result[buyer] = Some(false),
            Critical => {
                self.balance -= AMOUNT;
                self.result[buyer] = Some(true);
            }
            Load => self.read[buyer] = Some(self.balance),
            CompareExchange if self.read[buyer] != Some(self.balance) => {
                self.retries += 1;
                self.read[buyer] = None;
            }
            CompareExchange | Store => {
                self.balance = self.read[buyer].unwrap() - AMOUNT;
                self.result[buyer] = Some(true);
            }
        }
        if self.result == [Some(true); 2] {
            return Err("two refunds");
        }
        Ok(())
    }
}

#[test]
fn the_same_balance_can_hide_a_second_success() {
    let mut serial = Refunds::new(LoadStore);
    let good = run(&mut serial, 2, 3);
    let chosen = |trace: &[Decision<_>]| trace.iter().map(|d| d.chosen).collect::<Vec<_>>();
    assert_eq!(good.outcome, Outcome::Complete);
    assert_eq!(chosen(&good.trace), [(A, Load), (A, Store), (B, Load)]);
    assert_eq!(serial.result, [Some(true), Some(false)]);
    assert_eq!(serial.balance, 3_000);

    let mut raced = Refunds::new(LoadStore);
    let bad = run(&mut raced, 6, 4);
    assert_eq!(bad.outcome, Outcome::Failed("two refunds"));
    assert_eq!(
        chosen(&bad.trace),
        [(A, Load), (B, Load), (A, Store), (B, Store)]
    );
    assert_eq!(bad.trace[0].runnable, [(A, Load), (B, Load)]);
    assert_eq!(bad.trace[3].runnable, [(B, Store)]);
    assert_eq!(raced.read, [Some(10_000); 2]);
    assert_eq!(raced.result, [Some(true); 2]);
    assert_eq!(raced.balance, 3_000);
    assert_eq!(run(&mut Refunds::new(LoadStore), 6, 4), bad);
    let mut again = Refunds::new(LoadStore);
    assert_eq!(replay(&mut again, &bad.trace), Run { seed: None, ..bad });
    assert_eq!(again, raced);

    let mut cas = Refunds::new(Cas);
    let retried = run(&mut cas, 6, 5);
    assert_eq!(retried.outcome, Outcome::Complete);
    assert_eq!(
        chosen(&retried.trace),
        [
            (A, Load),
            (B, Load),
            (A, CompareExchange),
            (B, CompareExchange),
            (B, Load)
        ]
    );
    assert_eq!(cas.retries, 1);
    assert_eq!(cas.result, serial.result);
    assert_eq!(cas.balance, 3_000);
}

#[test]
fn all_conditional_refund_paths() {
    for (method, paths, failures) in [(Mutex, 2, 0), (Cas, 6, 0), (LoadStore, 6, 4)] {
        let mut retries = 0;
        let found = explore_with(
            || Refunds::new(method),
            |model, path| {
                assert_eq!(model.balance, 3_000);
                assert!(!model.result.contains(&None));
                let paid = model.result.iter().filter(|v| **v == Some(true)).count();
                match path.outcome {
                    Outcome::Complete => assert_eq!(paid, 1),
                    Outcome::Failed("two refunds") => assert_eq!(paid, 2),
                    _ => panic!("{path:?}"),
                }
                retries += model.retries;
            },
        );
        assert!(found.exhaustive());
        assert_eq!((found.paths, found.failures), (paths, failures));
        assert_eq!(retries, if method == Cas { 4 } else { 0 });
        if let Some(bad) = found.first_failure {
            assert_eq!(replay(&mut Refunds::new(method), &bad.trace), bad);
        } else {
            assert_eq!(failures, 0);
        }
    }
}

#[test]
fn replay_checks_every_choice_and_both_ends() {
    let trace = run(&mut Refunds::new(LoadStore), 6, 4).trace;
    let reject = |edited: Vec<Decision<_>>, index, reason| {
        let mut model = Refunds::new(LoadStore);
        let run = replay(&mut model, &edited);
        assert_eq!(run.outcome, Outcome::Diverged(reason));
        assert_eq!(run.trace, trace[..index]);
    };
    let mut changed = trace.clone();
    changed[1].runnable[0] = (A, Load); // Still two choices, B is still runnable.
    reject(changed, 1, Mismatch::RunnableChanged);
    let mut unavailable = trace.clone();
    unavailable[3].chosen = (A, Store);
    reject(unavailable, 3, Mismatch::NotRunnable);
    reject(trace[..3].to_vec(), 3, Mismatch::Truncated);
    let mut extra = trace.clone();
    extra.push(trace[0].clone());
    reject(extra, 4, Mismatch::Trailing);
}

// A negative count means waiting, zero means done.
struct Jobs<const N: usize>([i32; N]);

impl<const N: usize> Model for Jobs<N> {
    type Id = usize;
    type Failure = ();

    fn runnable(&self) -> Option<Vec<usize>> {
        (self.0 != [0; N]).then(|| (0..N).filter(|&i| self.0[i] > 0).collect())
    }

    fn step(&mut self, id: usize) -> Result<(), ()> {
        self.0[id] -= 1;
        Ok(())
    }
}

#[test]
fn a_stalled_or_unfinished_run_is_never_exhaustive() {
    assert_eq!(run(&mut Jobs([0]), 0, 0).outcome, Outcome::Complete);
    assert_eq!(run(&mut Jobs([1]), 0, 0).outcome, Outcome::StepLimit);
    for (work, steps, outcome) in [
        ([1, -1], 1, Outcome::Blocked),
        ([i32::MAX, 0], STEPS, Outcome::StepLimit),
    ] {
        let search = explore(|| Jobs(work));
        assert!(!search.exhaustive());
        assert_eq!(search.paths, 0);
        let interrupted = search.interrupted.unwrap();
        assert_eq!(interrupted.outcome, outcome);
        assert_eq!(interrupted.trace.len(), steps);
    }
}

#[test]
fn two_unconditional_steps_per_thread() {
    for (search, paths) in [
        (explore(|| Jobs([2; 2])), 6),
        (explore(|| Jobs([2; 3])), 90),
        (explore(|| Jobs([2; 4])), 2520),
    ] {
        assert!(search.exhaustive());
        assert_eq!((search.paths, search.failures), (paths, 0));
    }
    let large = explore(|| Jobs([2; 5]));
    assert!(!large.exhaustive());
    assert!(large.interrupted.is_none());
    assert_eq!((large.paths, large.samples), (PATHS + SAMPLES, SAMPLES));
}

#[test]
fn bounded_search_distinguishes_exact_empty_truncated_and_sampled() {
    let search = |paths, samples| {
        let mut visits = 0;
        let limits = Limits {
            paths,
            samples,
            steps: 4,
        };
        let result = explore_bounded(7, limits, || Jobs([2; 2]), |_, _| visits += 1);
        assert_eq!(visits, result.paths);
        assert_eq!(result.seed, 7);
        assert!(result.interrupted.is_none());
        result
    };
    for (paths, samples, visited, sampled, exhaustive) in [
        (0, 0, 0, 0, false),
        (0, 1, 1, 1, false),
        (0, 2, 2, 2, false),
        (0, 3, 3, 3, false),
        (5, 0, 5, 0, false),
        (5, 3, 8, 3, false),
        (6, 3, 6, 0, true),
        (usize::MAX, 1, 6, 0, true),
    ] {
        let result = search(paths, samples);
        assert_eq!((result.paths, result.samples), (visited, sampled));
        assert_eq!(result.seeded_samples(), sampled.saturating_sub(2));
        assert_eq!(result.exhaustive(), exhaustive);
        assert_eq!(result.truncated, !exhaustive);
    }
}

#[test]
fn every_path_respects_the_step_limit_including_samples() {
    // The two serial orders return after three steps. Interleaving
    // both loads first needs a fourth step.
    let limits = Limits {
        paths: 1,
        samples: 3,
        steps: 3,
    };
    let result = explore_bounded(0, limits, || Refunds::new(LoadStore), |_, _| {});
    assert!(!result.exhaustive());
    assert_eq!(result.paths, 1);
    let stopped = result.interrupted.unwrap();
    assert_eq!(stopped.trace.len(), 3);
    assert_eq!(stopped.outcome, Outcome::StepLimit);
}

#[test]
fn sample_only_when_the_last_systematic_path_has_a_successor() {
    struct Bits(usize);
    impl Model for Bits {
        type Id = u8;
        type Failure = ();

        fn runnable(&self) -> Option<Vec<u8>> {
            (self.0 > 0).then(|| vec![42, 7])
        }

        fn step(&mut self, _: u8) -> Result<(), ()> {
            self.0 -= 1;
            Ok(())
        }
    }
    let exact = explore(|| Bits(12));
    assert!(exact.exhaustive());
    assert_eq!(exact.paths, PATHS);

    let first_choices = || {
        let mut first = Vec::new();
        let search = explore_with(|| Bits(13), |_, path| first.push(path.trace[0].chosen));
        assert!(!search.exhaustive());
        assert!(first[..PATHS].iter().all(|&id| id == 7));
        assert!(first[PATHS..].contains(&42));
        first
    };
    assert_eq!(first_choices(), first_choices());
}

#[test]
fn a_seed_is_drawn_once_and_survives_every_stop() {
    let mut draws = 0;
    let mut draw = || {
        draws += 1;
        6
    };
    assert_eq!(Seed::default().resolve_with(&mut draw), 0);
    assert_eq!(Seed::Fixed(u64::MAX).resolve_with(&mut draw), u64::MAX);
    let seed = Seed::Random.resolve_with(&mut draw);
    assert_eq!(draws, 1);
    let bad = run(&mut Refunds::new(LoadStore), seed, 4);
    assert_eq!(bad.seed, Some(6));
    assert_eq!(bad.outcome, Outcome::Failed("two refunds"));
    assert_eq!(replay(&mut Refunds::new(LoadStore), &bad.trace).seed, None);
    for (work, stop) in [
        (0, Outcome::Complete),
        (-1, Outcome::Blocked),
        (2, Outcome::StepLimit),
    ] {
        let path = run(&mut Jobs([work]), Seed::Random, 1);
        assert_eq!(path.outcome, stop);
        assert_eq!(run(&mut Jobs([work]), path.seed.unwrap(), 1), path);
    }
    let small = explore_seeded(Seed::Random, || Jobs([2; 2]), |_, _| {});
    assert!(small.exhaustive());
    assert_eq!(small.paths, 6);
    assert_eq!(
        small,
        explore_seeded(small.seed, || Jobs([2; 2]), |_, _| {})
    );
}

#[test]
fn eight_readers_can_all_read_before_the_first_write() {
    let sample = |seed: Seed| {
        let mut schedules = Vec::new();
        let mut index = 0;
        let search = explore_seeded(
            seed,
            || Jobs([2; 8]),
            |_, path| {
                if index < PATHS {
                    // With two steps per thread, a missing thread already wrote.
                    assert!(path.trace[8].runnable.len() < 8);
                } else {
                    schedules.push(path.trace.iter().map(|d| d.chosen).collect::<Vec<_>>());
                }
                index += 1;
            },
        );
        assert!(!search.exhaustive());
        assert_eq!((search.paths, search.samples), (PATHS + SAMPLES, SAMPLES));
        assert_eq!(schedules[0], (0..8).cycle().take(16).collect::<Vec<_>>());
        assert_eq!(
            schedules[1],
            (0..8).rev().cycle().take(16).collect::<Vec<_>>()
        );
        (search.seed, schedules)
    };
    let default = sample(Seed::default());
    assert_eq!(default.0, 0);
    let (seed, schedules) = sample(Seed::Random);
    assert_eq!(sample(Seed::Fixed(seed)), (seed, schedules));
    assert_ne!(default.1[2..], sample(Seed::Fixed(7)).1[2..]);
}
