// Run with `cargo run --example minimal_scenario`.
// A put after a delete should make the new value readable.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use verificable::testing::{
    cases::{Cases, Config, Failure, Status},
    scenario::{Outcome, Step, Stop, minimize},
    schedule::Model,
};

const NAME: &str = "store-v1";
const SEED: u64 = 42;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
enum Op {
    Put(u8, u64),
    Delete(u8),
    Get(u8),
}

use Op::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct WrongRead {
    id: usize,
    key: u8,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
struct Store {
    actual: BTreeMap<u8, Option<u64>>,
    expected: BTreeMap<u8, u64>,
}

struct Run {
    pending: VecDeque<Step<Op>>,
    store: Store,
}

impl Run {
    fn new(store: Store, input: &[Step<Op>]) -> Self {
        Self {
            pending: input.to_vec().into(),
            store,
        }
    }

    fn observe(&self) -> Store {
        self.store.clone()
    }
}

impl Model for Run {
    type Id = usize;
    type Failure = WrongRead;

    fn runnable(&self) -> Option<Vec<usize>> {
        self.pending.front().map(|step| vec![step.id])
    }

    fn step(&mut self, id: usize) -> Result<(), WrongRead> {
        let Store { actual, expected } = &mut self.store;
        match self.pending.pop_front().unwrap().operation {
            Put(key, value) => {
                // Bug: a tombstone prevents reinsertion.
                if actual.get(&key) != Some(&None) {
                    actual.insert(key, Some(value));
                }
                expected.insert(key, value);
            }
            Delete(key) => {
                if let Some(slot) = actual.get_mut(&key) {
                    *slot = None;
                }
                expected.remove(&key);
            }
            Get(key) => {
                if actual.get(&key).copied().flatten() != expected.get(&key).copied() {
                    return Err(WrongRead { id, key });
                }
            }
        }
        Ok(())
    }
}

type Saved = Failure<Vec<Step<Op>>, usize, WrongRead, Store>;

fn has_read(input: &[Step<Op>]) -> bool {
    input.iter().any(|step| matches!(step.operation, Get(_)))
}

fn generate() -> Cases<'static, Vec<Step<Op>>> {
    Cases::generate(|g| {
        let value = g.number(100);
        let read = if g.any::<bool>() { 7 } else { 2 };
        Step::numbered([
            Get(2),
            Put(2, 50),
            Put(7, value),
            Get(2),
            Delete(7),
            Get(7),
            Put(2, 60),
            Put(7, value + 1),
            Get(2),
            Get(read),
        ])
    })
    .requires(|input| has_read(input))
    .with(Config {
        cases: 8,
        shrink: 0,
        ..Config::default()
    })
    .seed(SEED)
}

fn evaluate(store: Store, steps: &[Step<Op>]) -> Outcome<WrongRead, Saved> {
    let input = steps.to_vec();
    match generate().accepts(&input) {
        Ok(true) => {}
        Ok(false) => return Outcome::Rejected,
        Err(reason) => return Outcome::Incomplete(reason),
    }
    let result = Cases::fixed([input])
        .with(Config {
            shrink: 0,
            ..Config::single()
        })
        .seed(SEED)
        .check(NAME, |input| Run::new(store.clone(), input), Run::observe);
    match (result.status, result.first_failure) {
        (Status::Passed, None) => Outcome::Passed,
        (Status::Failed, Some(recording)) => Outcome::Failed {
            kind: *recording.kind(),
            recording,
        },
        (status, _) => Outcome::Incomplete(format!(
            "{status:?} {:?} {:?}",
            result.interruption, result.error
        )),
    }
}

fn replay(store: Store, steps: &[Step<Op>], saved: &Saved) -> Result<WrongRead, String> {
    let input = steps.to_vec();
    if !generate().accepts(&input)? {
        return Err("rejected input".into());
    }
    saved
        .replay_for(NAME, &input, |input| Run::new(store, input), Run::observe)
        .map_err(|error| error.to_string())?;
    Ok(*saved.kind())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let found = generate().check(
        NAME,
        |input| Run::new(Store::default(), input),
        Run::observe,
    );
    assert_eq!(found.status, Status::Failed);
    let original = found.first_failure.unwrap();
    let report = minimize(
        original.input(),
        *original.kind(),
        100,
        Store::default,
        evaluate,
        replay,
    )?;
    assert_eq!(report.stop, Stop::LocalMinimum);
    assert_eq!(report.reduced_len(), 4);

    // Check the saved counterexample without drawing any new inputs.
    let saved = Saved::decode(&report.recording.encode()?)?;
    assert_eq!(
        replay(Store::default(), &report.reduced, &saved)?,
        *original.kind()
    );
    println!(
        "seed={} inputs={} paths={} steps={} failure={:?}",
        found.seed,
        found.inputs,
        found.paths,
        found.steps,
        original.kind()
    );
    println!(
        "original={} reduced={} attempts={} accepted={} passed={} rejected={} other_failures={} replays={} stop={:?}",
        report.original_len,
        report.reduced_len(),
        report.attempts,
        report.accepted,
        report.passed,
        report.rejected,
        report.other_failures,
        report.replays,
        report.stop
    );
    for step in report.reduced {
        println!("{} {:?}", step.id, step.operation);
    }
    println!("Replayed {} recorded decisions", saved.trace().len());
    Ok(())
}
