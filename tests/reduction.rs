use std::cell::Cell;
use std::collections::BTreeSet;
use std::fmt::Debug;
use verificable::testing::{
    cases::{Cases, Failure, Status},
    schedule::{
        self, Limits, Outcome,
        reduction::{self, Access, Model, Report},
    },
};

#[path = "reduction/limits.rs"]
mod limits;
#[path = "reduction/races.rs"]
mod races;

type Ends<M> = Vec<(M, Outcome<&'static str>)>;

fn oracle<M: schedule::Model<Failure = &'static str> + Clone>(mut initial: M) -> Ends<M> {
    let prepared = initial.prepare();
    let mut frontier = vec![(initial, prepared)];
    let mut ends = Vec::new();
    while let Some((state, result)) = frontier.pop() {
        let outcome = match result {
            Err(error) => Outcome::Failed(error),
            Ok(()) => match state.runnable() {
                None => Outcome::Complete,
                Some(ids) if ids.is_empty() => Outcome::Blocked,
                Some(ids) => {
                    for id in BTreeSet::from_iter(ids) {
                        let mut next = state.clone();
                        let result = next.step(id);
                        frontier.push((next, result));
                    }
                    continue;
                }
            },
        };
        ends.push((state, outcome));
    }
    ends
}

#[derive(Clone)]
struct Observed<'a, M> {
    state: M,
    history: Vec<M>,
    calls: &'a Cell<usize>,
}

impl<M: schedule::Model + Clone> schedule::Model for Observed<'_, M> {
    type Id = M::Id;
    type Failure = M::Failure;

    fn prepare(&mut self) -> Result<(), Self::Failure> {
        self.history.push(self.state.clone());
        let result = self.state.prepare();
        self.history.push(self.state.clone());
        result
    }

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        self.state.runnable()
    }

    fn step(&mut self, id: Self::Id) -> Result<(), Self::Failure> {
        self.calls.set(self.calls.get() + 1);
        let result = self.state.step(id);
        self.history.push(self.state.clone());
        result
    }
}

impl<M: Model> Model for Observed<'_, M> {
    type Key = M::Key;

    fn access(&self, id: Self::Id) -> Access<Self::Key> {
        self.state.access(id)
    }
}

fn reduced<M: Model<Id = usize, Failure = &'static str> + Eq + Debug>(
    initial: M,
    limits: Limits,
) -> (Report, Ends<M>) {
    let calls = Cell::new(0);
    let start = || Observed {
        state: initial.clone(),
        history: Vec::new(),
        calls: &calls,
    };
    let mut replay_steps = 0;
    let mut ends = Vec::new();
    let report = reduction::explore(limits, start, |model, run| {
        let mut fresh = start();
        let replay = schedule::replay(&mut fresh, &run.trace);
        replay_steps += replay.trace.len();
        if run.outcome == Outcome::StepLimit {
            assert_eq!(replay.trace, run.trace);
            assert_eq!(
                replay.outcome,
                Outcome::Diverged(schedule::Mismatch::Truncated)
            );
        } else {
            assert_eq!(replay, *run);
        }
        assert_eq!(fresh.history, model.history);
        ends.push((model.state.clone(), run.outcome.clone()));
    });
    assert_eq!(report.steps, calls.get() - replay_steps);
    assert_eq!(report.paths, ends.len());
    (report, ends)
}

fn compare<M: Model<Id = usize, Failure = &'static str> + Eq + Debug>(
    initial: M,
) -> (usize, Report, Ends<M>) {
    let all = oracle(initial.clone());
    let (report, seen) = reduced(initial, Limits::default());
    assert!(report.exhaustive && !report.truncated);
    for observation in &all {
        assert!(seen.contains(observation), "missed {observation:?}");
    }
    for observation in &seen {
        assert!(all.contains(observation), "invented {observation:?}");
    }
    (all.len(), report, seen)
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Workers {
    left: [u8; 3],
    forbid_last: bool,
    known: bool,
}

fn workers(forbid_last: bool) -> Workers {
    Workers {
        left: [3; 3],
        forbid_last,
        known: true,
    }
}

impl schedule::Model for Workers {
    type Id = usize;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<usize>> {
        (self.left != [0; 3]).then(|| {
            [2, 1, 0, 2]
                .into_iter()
                .filter(|&i| self.left[i] > 0)
                .collect()
        })
    }

    fn step(&mut self, id: usize) -> Result<(), Self::Failure> {
        let first = self.left == [3; 3];
        self.left[id] -= 1;
        if first && self.forbid_last && id == 2 {
            Err("forbidden first worker")
        } else {
            Ok(())
        }
    }
}

impl Model for Workers {
    type Key = usize;

    fn access(&self, id: usize) -> Access<usize> {
        if !self.known || (self.forbid_last && self.left == [3; 3]) {
            Access::Unknown
        } else {
            Access::Write(id)
        }
    }
}

#[test]
fn independent_orders_collapse_but_missing_effects_keep_all_1680() {
    let (raw, report, seen) = compare(workers(false));
    assert_eq!(raw, 1680);
    assert_eq!((report.paths, report.steps, report.pruned), (1, 63, 81));
    assert!(!report.fallback);
    assert_eq!(seen[0].0.left, [0; 3]);
    assert_eq!(seen[0].1, Outcome::Complete);

    let (_, full, _) = compare(Workers {
        known: false,
        ..workers(false)
    });
    assert!(full.fallback);
    assert_eq!((full.paths, full.pruned), (raw, 0));
}

#[test]
fn worker_two_first_survives_both_batch_sizes_and_replays_a_v1_recording() {
    let (raw, report, seen) = compare(workers(true));
    assert_eq!((raw, report.paths), (1121, 3));
    assert!(report.fallback);
    assert_eq!(seen[2].0.left, [3, 3, 2]);
    assert_eq!(seen[2].1, Outcome::Failed("forbidden first worker"));

    let start = |_: &()| workers(true);
    let observe = |w: &Workers| w.left;
    let saved = concat!(
        "cases-v1 cd5f0156833305e6a96b78ef5c59008015413c2f22a396b02c30593ebf7ac681\n",
        r#"["workers",null,0,0,null,false,[[[0,1,2],2]],[[3,3,3],[3,3,3],[3,3,2]],"forbidden first worker"]"#,
    );
    let old = Failure::<(), usize, &str, [u8; 3]>::decode(saved).unwrap();
    assert_eq!(old.replay("workers", start, observe).unwrap(), seen[2].0);
    for n in [38, 39] {
        let batch = Cases::fixed(vec![(); n]).prepare();
        for plan in batch.plans() {
            let (bounded, paths) = reduced(workers(true), plan.limits);
            assert_eq!(bounded, report);
            assert_eq!(paths, seen);
        }
        let ordinary = batch.check("workers", start, observe);
        assert_eq!(ordinary.status, Status::Failed);
        let first = ordinary.first_failure.unwrap();
        assert_eq!(first.encode().unwrap(), saved);
        assert_eq!(first.replay("workers", start, observe).unwrap(), seen[2].0);
    }
}
