//! One JSON job per process. See ci/schedules.py for the bounded sweep.
//! Counts refer to explicit choices in a finite model, never OS or Tokio runs.
#[path = "schedule_cost/limited.rs"]
mod limited;
#[path = "schedule_cost/model.rs"]
mod model;
#[cfg(test)]
#[path = "schedule_cost/tests.rs"]
mod tests;

use model::{State, Workload};
use serde::{Deserialize, Serialize};
use std::{collections::BTreeSet, time::Instant};
use verificable::testing::{
    cases::Cases,
    schedule::{self, Limits, Outcome, reduction},
};

type Run = schedule::Run<usize, &'static str>;

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Policy {
    Mixed,
    Systematic,
    Seeded,
    Dpor,
    Context,
    Coverage,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Job {
    workload: Workload,
    broken: bool,
    policy: Policy,
    seed: u64,
    paths: usize,
    samples: usize,
    steps: usize,
    // Compare just the first plan under pressure. The regression test
    // separately checks the complete batch, including the no-failure control.
    first_of: Option<usize>,
}

impl Job {
    fn start(self) -> State {
        State::new(self.workload, self.broken)
    }

    fn limits(self) -> Limits {
        let limits = Limits {
            paths: self.paths,
            samples: self.samples,
            steps: self.steps,
        };
        assert!(self.steps > 0 && self.paths.checked_add(self.samples).is_some_and(|n| n > 0));
        match self.policy {
            Policy::Mixed => assert!(self.paths > 0 && self.samples > 0),
            Policy::Seeded => assert_eq!(self.paths, 0),
            _ => assert_eq!(self.samples, 0),
        }
        if let Some(n) = self.first_of {
            assert!((38..=40).contains(&n));
            let batch = Cases::fixed(vec![(); n]).seed(self.seed).prepare();
            let plan = batch.plans().next().unwrap();
            assert_eq!(plan.seed, self.seed);
            assert_eq!(self.steps, plan.limits.steps);
            assert_eq!(
                self.paths + self.samples,
                plan.limits.paths + plan.limits.samples
            );
            if self.policy == Policy::Mixed {
                assert_eq!(limits, plan.limits);
            }
        }
        limits
    }
}

#[derive(Serialize)]
struct Witness {
    path: usize,
    path_seed: Option<u64>,
    outcome: &'static str,
    decisions: Vec<(Vec<usize>, usize)>,
    observations: Vec<Vec<u8>>,
    values: Vec<u8>,
    // Time at discovery excludes replays. Confirmation includes them.
    discovery_ns: u128,
    confirmed_ns: u128,
}

#[derive(Default, Serialize)]
struct Metrics {
    status: &'static str,
    truncated: bool,
    fallback: bool,
    pruned: usize,
    max_switches: Option<usize>,
    context_cutoffs: usize,
    attempted: usize,
    completed: usize,
    samples: usize,
    seeded: usize,
    distinct: usize,
    revisits: usize,
    steps: usize,
    trace_steps: usize,
    failures: usize,
    blocked: usize,
    step_limited: usize,
    replayed: usize,
    replay_mismatches: usize,
    first: Option<Witness>,
    exploration_ns: u128,
    replay_ns: u128,
    shrink_ns: Option<u128>,
    observations: BTreeSet<(&'static str, Vec<u8>)>,
    #[serde(skip)]
    traces: BTreeSet<Vec<u8>>,
}

struct Meter {
    job: Job,
    start: Instant,
    data: Metrics,
}

fn reproduced(job: Job, state: &State, run: &Run) -> bool {
    let mut fresh = job.start();
    let again = schedule::replay(&mut fresh, &run.trace);
    let violation = state.violation(&run.outcome);
    violation.is_some()
        && fresh.violation(&again.outcome) == violation
        && again.trace == run.trace
        && again.outcome == run.outcome
        && fresh == *state
}

impl Meter {
    fn visit(&mut self, state: &State, run: &Run) {
        let m = &mut self.data;
        m.attempted += 1;
        m.seeded += usize::from(run.seed.is_some());
        m.trace_steps += run.trace.len();
        // From a fixed input each chosen prefix determines its runnable
        // sets. Store the complete sequence, with equality, not a digest.
        m.traces
            .insert(run.trace.iter().map(|d| d.chosen as u8).collect());
        match run.outcome {
            Outcome::Complete | Outcome::Failed(_) => m.completed += 1,
            Outcome::Blocked => m.blocked += 1,
            Outcome::StepLimit => {
                m.step_limited += 1;
                return;
            }
            Outcome::Diverged(_) => panic!("non-deterministic search"),
        };
        let violation = state.violation(&run.outcome);
        m.observations
            .insert((violation.unwrap_or("complete"), state.values.clone()));
        let Some(outcome) = violation else { return };
        m.failures += usize::from(run.outcome != Outcome::Blocked);
        // Replay every candidate immediately, even on repeated paths.
        let before = Instant::now();
        let discovery_ns = before.duration_since(self.start).as_nanos() - m.replay_ns;
        let ok = reproduced(self.job, state, run);
        let after = Instant::now();
        m.replay_ns += after.duration_since(before).as_nanos();
        if !ok {
            m.replay_mismatches += 1;
            return;
        }
        m.replayed += 1;
        m.first.get_or_insert_with(|| Witness {
            path: m.attempted,
            path_seed: run.seed,
            outcome,
            decisions: run
                .trace
                .iter()
                .map(|d| (d.runnable.clone(), d.chosen))
                .collect(),
            observations: state.log.clone(),
            values: state.values.clone(),
            discovery_ns,
            confirmed_ns: after.duration_since(self.start).as_nanos(),
        });
    }
}

fn measure(job: Job) -> Metrics {
    let limits = job.limits();
    let mut meter = Meter {
        job,
        start: Instant::now(),
        data: Metrics::default(),
    };
    let start = || job.start();
    let mut visit = |state: &State, run: &Run| meter.visit(state, run);
    let status = match job.policy {
        Policy::Mixed | Policy::Systematic => {
            let report = schedule::explore_bounded(job.seed, limits, start, visit);
            let m = &mut meter.data;
            assert_eq!(report.paths, m.completed);
            m.steps = m.trace_steps;
            m.truncated = report.truncated;
            m.samples = report.samples;
            if report.exhaustive() {
                "exhaustive"
            } else if report.samples > 0 {
                "sampled"
            } else {
                "bounded"
            }
        }
        Policy::Seeded => {
            // No round robins. Distinct low 32-bit root seeds use disjoint streams.
            for index in 0..limits.samples {
                let mut state = start();
                let seed = job.seed ^ ((index as u64) << 32);
                let run = schedule::run(&mut state, seed, limits.steps);
                visit(&state, &run);
                if !matches!(run.outcome, Outcome::Complete | Outcome::Failed(_)) {
                    break;
                }
            }
            let m = &mut meter.data;
            m.steps = m.trace_steps;
            m.samples = m.completed;
            "sampled"
        }
        Policy::Dpor => {
            let report = reduction::explore(limits, start, visit);
            let m = &mut meter.data;
            assert_eq!(report.paths, m.attempted);
            m.steps = report.steps;
            m.pruned = report.pruned;
            m.fallback = report.fallback;
            m.truncated = report.truncated;
            if report.exhaustive {
                "classes_exhaustive"
            } else {
                "bounded"
            }
        }
        Policy::Context | Policy::Coverage => {
            limited::explore(&mut meter);
            "bounded"
        }
    };
    let mut m = meter.data;
    m.exploration_ns = meter.start.elapsed().as_nanos() - m.replay_ns;
    m.distinct = m.traces.len();
    m.revisits = m.attempted - m.distinct;
    m.status = if m.replay_mismatches > 0 {
        "replay_mismatch"
    } else if m.step_limited > 0 || (m.blocked > 0 && job.policy != Policy::Dpor) {
        "interrupted"
    } else {
        status
    };
    m
}

fn main() {
    let job: Job = serde_json::from_str(&std::env::args().nth(1).expect("one JSON job")).unwrap();
    let metrics = measure(job);
    println!("{}", serde_json::json!({"job": job, "metrics": metrics}));
}
