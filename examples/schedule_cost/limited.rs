//! Two intentionally incomplete searches. Neither consults dependencies.
use super::{Meter, Policy, Run, State, Workload};
use std::collections::BTreeMap;
use verificable::testing::schedule::{Decision, Model, Outcome};

// The program counters guide choices only. Equal counters never justify
// merging two states or dropping an enabled edge.
type Hits = BTreeMap<Vec<usize>, Vec<usize>>;

fn guided(state: &State, hits: &mut Hits, ids: &[usize], seed: u64) -> usize {
    let progress = state.log.iter().map(Vec::len).collect();
    let counts = hits
        .entry(progress)
        .or_insert_with(|| vec![0; state.log.len()]);
    let round = counts.iter().sum::<usize>() / ids.len();
    let offset = (seed as usize).wrapping_add(round);
    let chosen = *ids
        .iter()
        .min_by_key(|&&i| (counts[i], i.wrapping_add(offset) % counts.len()))
        .unwrap();
    counts[chosen] += 1;
    chosen
}

pub fn explore(meter: &mut Meter) {
    let job = meter.job;
    let mut hits = Hits::new();
    if job.policy == Policy::Context {
        // Count every change of worker, including forced switches. Allow
        // one more switch than the shortest all-serial counter schedule.
        meter.data.max_switches = Some(job.start().log.len());
    }
    loop {
        walk(meter, &mut hits, job.start(), &mut Vec::new(), 0, Ok(()));
        if job.policy == Policy::Context
            || meter.data.attempted == job.paths
            || meter.data.completed < meter.data.attempted
        {
            break;
        }
    }
}

fn walk(
    meter: &mut Meter,
    hits: &mut Hits,
    state: State,
    trace: &mut Vec<Decision<usize>>,
    switches: usize,
    result: Result<(), &'static str>,
) {
    let job = meter.job;
    let outcome = match (result, state.runnable()) {
        (Err(kind), _) => Outcome::Failed(kind),
        (_, None) => Outcome::Complete,
        (_, Some(ids)) if ids.is_empty() => Outcome::Blocked,
        _ if trace.len() == job.steps => Outcome::StepLimit,
        (_, Some(ids)) => {
            let prev = trace.last().map(|d| d.chosen);
            let choices = if job.policy == Policy::Coverage {
                vec![guided(&state, hits, &ids, job.seed)]
            } else {
                ids.clone()
            };
            for chosen in choices {
                if meter.data.completed < meter.data.attempted {
                    return;
                }
                if meter.data.attempted == job.paths {
                    meter.data.truncated = true;
                    return;
                }
                let next = switches + usize::from(prev.is_some_and(|id| id != chosen));
                if let Some(bound) = meter.data.max_switches {
                    // Each other unfinished counter worker needs at least one
                    // future switch. First can only fail at the root.
                    let required = match job.workload {
                        Workload::Counter { .. } | Workload::First { .. } => ids.len() - 1,
                        _ => 0,
                    };
                    if next + required > bound {
                        meter.data.context_cutoffs += 1;
                        continue;
                    }
                }
                let mut fresh = state.clone();
                trace.push(Decision {
                    runnable: ids.clone(),
                    chosen,
                });
                meter.data.steps += 1;
                let result = fresh.step(chosen);
                walk(meter, hits, fresh, trace, next, result);
                trace.pop();
            }
            return;
        }
    };
    let run = Run {
        seed: None,
        trace: std::mem::take(trace),
        outcome,
    };
    meter.visit(&state, &run);
    *trace = run.trace;
}
