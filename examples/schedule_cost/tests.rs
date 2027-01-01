use super::*;
use schedule::{Decision, Model};
use verificable::testing::cases::{Config, Status};

fn job(workload: Workload, broken: bool, policy: Policy) -> Job {
    Job {
        workload,
        broken,
        policy,
        seed: 0,
        paths: 4224,
        samples: 0,
        steps: 256,
        first_of: None,
    }
}

fn counter(workers: usize, events: usize, keys: usize) -> Workload {
    Workload::Counter {
        workers,
        events,
        keys,
    }
}

#[test]
fn ordered_events_and_repeated_samples_are_counted_separately() {
    let limits = Limits::default();
    assert_eq!(
        (limits.paths, limits.samples, limits.steps),
        (4096, 128, 256)
    );
    for (workers, events, paths) in [(2, 2, 6), (2, 3, 20), (3, 3, 1680)] {
        let work = counter(workers, events, workers);
        let m = measure(job(work, false, Policy::Systematic));
        assert_eq!(m.status, "exhaustive");
        assert_eq!(
            (m.attempted, m.completed, m.distinct),
            (paths, paths, paths)
        );
        assert_eq!(m.steps, paths * workers * events);
        assert_eq!((m.failures, m.replayed, m.observations.len()), (0, 0, 1));
    }
    let base = job(counter(2, 2, 1), true, Policy::Systematic);
    let m = measure(base);
    assert_eq!((m.failures, m.replayed, m.replay_mismatches), (4, 4, 0));
    let m = measure(Job {
        policy: Policy::Seeded,
        paths: 0,
        samples: 20,
        ..base
    });
    assert_eq!(m.status, "sampled");
    assert_eq!((m.completed, m.seeded, m.samples), (20, 20, 20));
    assert!(m.revisits >= 14 && m.failures == m.replayed);
    let m = measure(Job { steps: 1, ..base });
    assert_eq!(m.status, "interrupted");
    assert_eq!((m.attempted, m.completed, m.step_limited), (1, 0, 1));
}

#[test]
fn pressure_keeps_the_reverse_round_robin_and_the_seeded_tail() {
    let work = Workload::First { workers: 3 };
    for (n, paths) in [(38, 54), (39, 52), (40, 51)] {
        let batch = Cases::fixed(vec![(); n])
            .with(Config {
                shrink: 0,
                ..Config::default()
            })
            .prepare();
        let (report, sampling) = batch.check_with_sampling(
            "first-v1",
            |_| State::new(work, false),
            |s| s.values.clone(),
        );
        assert_eq!(report.status, Status::Sampled);
        assert_eq!(
            (report.inputs, report.paths, sampling.seeded_samples),
            (n, n * (paths + 13), n * 11)
        );
        let base = job(work, true, Policy::Mixed);
        let m = measure(Job {
            first_of: Some(n),
            paths,
            samples: 13,
            ..base
        });
        assert_eq!((m.samples, m.seeded), (13, 11));
        let first = m.first.unwrap();
        assert_eq!((first.path, first.path_seed), (paths + 2, None));
        assert_eq!(first.decisions, [(vec![0, 1, 2], 2)]);
        assert_eq!(m.replayed, m.failures);
        // The old DFS-first allocation left 3, then 1, then 0 samples.
        let old = measure(Job {
            policy: if n == 40 {
                Policy::Systematic
            } else {
                Policy::Mixed
            },
            paths: 64,
            samples: paths + 13 - 64,
            ..base
        });
        assert_eq!(old.first.is_some(), n == 38);
    }
}

#[test]
fn incomplete_or_changed_evidence_is_never_confirmed() {
    let spec = job(Workload::First { workers: 3 }, true, Policy::Systematic);
    let mut state = spec.start();
    let step = Decision {
        runnable: state.runnable().unwrap(),
        chosen: 2,
    };
    let mut run = Run {
        seed: None,
        trace: vec![step],
        outcome: Outcome::Failed(state.step(2).unwrap_err()),
    };
    assert!(reproduced(spec, &state, &run));
    let control = job(spec.workload, false, spec.policy);
    assert!(!reproduced(control, &state, &run));
    state.log[2][0] = 1;
    assert!(!reproduced(spec, &state, &run));
    state.log[2][0] = 3;
    run.trace[0].runnable.pop();
    assert!(!reproduced(spec, &state, &run));
    run.trace.clear();
    let mut meter = Meter {
        job: spec,
        start: Instant::now(),
        data: Metrics::default(),
    };
    meter.visit(&state, &run);
    assert_eq!((meter.data.replay_mismatches, meter.data.replayed), (1, 0));
    assert!(meter.data.first.is_none());
}

// Enumerate the model tree independently of all six search implementations.
fn oracle(state: State, out: &mut BTreeSet<(&'static str, Vec<u8>)>) {
    match state.runnable() {
        None => {
            let label = state.violation(&Outcome::Complete).unwrap_or("complete");
            out.insert((label, state.values));
        }
        Some(ids) if ids.is_empty() => {
            out.insert(("blocked", state.values));
        }
        Some(ids) => {
            for id in ids {
                let mut next = state.clone();
                match next.step(id) {
                    Ok(()) => oracle(next, out),
                    Err(kind) => {
                        out.insert((kind, next.values));
                    }
                }
            }
        }
    }
}

#[test]
fn reduction_preserves_small_terminal_observations_including_deadlock() {
    for work in [
        counter(3, 3, 3),
        counter(3, 3, 2),
        counter(3, 3, 1),
        Workload::First { workers: 3 },
        Workload::Retry { workers: 3 },
        Workload::Cancel,
    ] {
        for broken in [false, true] {
            let spec = job(work, broken, Policy::Dpor);
            let mut expected = BTreeSet::new();
            oracle(spec.start(), &mut expected);
            let m = measure(spec);
            assert_eq!(m.status, "classes_exhaustive");
            assert_eq!(m.observations, expected, "{spec:?}");
            assert_eq!(m.replayed, m.failures + m.blocked);
            if matches!(work, Workload::Retry { .. } | Workload::Cancel) {
                assert!(m.fallback);
            }
            if matches!(work, Workload::Counter { keys: 3, .. }) {
                assert!(m.pruned > 0 && m.attempted < 1680);
            }
        }
    }
}

#[test]
fn context_and_coverage_are_independent_limits() {
    let work = counter(2, 2, 1);
    let m = measure(job(work, true, Policy::Context));
    // Six orders minus the two fully alternating orders.
    assert_eq!(
        (m.status, m.max_switches, m.completed),
        ("bounded", Some(2), 4)
    );
    assert!(m.context_cutoffs > 0);
    let m = measure(Job {
        paths: 8,
        ..job(work, true, Policy::Coverage)
    });
    assert_eq!(
        (m.status, m.max_switches, m.completed),
        ("bounded", None, 8)
    );
    assert_eq!((m.pruned, m.context_cutoffs), (0, 0));
    assert!(m.distinct > 2 && m.failures > 0);
}
