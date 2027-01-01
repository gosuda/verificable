use crate::testing::history::{Event, History, Report};
use std::collections::BTreeMap;

#[cfg(test)]
mod tests;

/// Empty or pending evidence is inconclusive. The other variants describe
/// a contradiction in a complete snapshot history.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum SnapshotError<K, V> {
    #[error("no transactions")]
    Empty,
    #[error("unfinished transactions {0:?}")]
    Pending(Vec<u64>),
    #[error("transaction {id} expected reads {expected:?}, observed {observed:?}")]
    Reads {
        id: u64,
        expected: Vec<Option<V>>,
        observed: Vec<Option<V>>,
    },
    #[error("overlapping transactions {first} and {second} both committed writes to {key:?}")]
    WriteConflict { first: u64, second: u64, key: K },
    #[error("expected final state {expected:?}, observed {observed:?}")]
    FinalState {
        expected: BTreeMap<K, V>,
        observed: BTreeMap<K, V>,
    },
}

pub(super) enum Access<K, V> {
    Read(K),
    Write(K, V),
}

struct Attempt<K, V> {
    accesses: Vec<Access<K, V>>,
    applied: bool,
}

struct Prediction<K, V> {
    reads: Vec<Option<V>>,
    writes: BTreeMap<K, V>,
}

// Reconstruct each transaction from its ordered accesses without looking
// at the store's private buffers, version counters or conflict predicate.
impl<K: Ord + Clone, V: Clone> Attempt<K, V> {
    fn predict(&self, initial: &BTreeMap<K, V>) -> Prediction<K, V> {
        let mut local = initial.clone();
        let mut reads = Vec::new();
        let mut writes = BTreeMap::new();
        for access in &self.accesses {
            match access {
                Access::Read(key) => reads.push(local.get(key).cloned()),
                Access::Write(key, value) => {
                    local.insert(key.clone(), value.clone());
                    if self.applied {
                        writes.insert(key.clone(), value.clone());
                    }
                }
            }
        }
        Prediction { reads, writes }
    }
}

// The client may be uncertain. The simulator knows exactly which attempts
// published and can therefore check their reads even after a lost reply.
pub(super) struct Journal<K, V> {
    initial: BTreeMap<K, V>,
    history: History<usize, Vec<Option<V>>>,
    attempts: Vec<Option<Attempt<K, V>>>,
}

impl<K, V> Journal<K, V> {
    pub(super) fn new(initial: BTreeMap<K, V>) -> Self {
        Self {
            initial,
            history: History::new(),
            attempts: Vec::new(),
        }
    }

    pub(super) fn begin(&mut self) -> usize {
        let index = self.attempts.len();
        self.attempts.push(None);
        self.history.invoke(index as u64, index);
        index
    }

    pub(super) fn finish(
        &mut self,
        index: usize,
        accesses: Vec<Access<K, V>>,
        reads: Vec<Option<V>>,
        applied: bool,
    ) {
        self.attempts[index] = Some(Attempt { accesses, applied });
        self.history.respond(index as u64, reads);
    }
}

impl<K: Ord + Clone, V: Clone + Eq> Journal<K, V> {
    pub(super) fn serializable(
        &self,
        observed: BTreeMap<K, V>,
        budget: usize,
    ) -> Report<BTreeMap<K, V>, Vec<Option<V>>> {
        self.history
            .check(self.initial.clone(), observed, budget, |state, &index| {
                let attempt = self.attempts[index]
                    .as_ref()
                    .expect("checked for pending calls");
                let prediction = attempt.predict(state);
                state.extend(prediction.writes);
                Ok(prediction.reads)
            })
    }

    pub(super) fn snapshot(&self, observed: BTreeMap<K, V>) -> Result<(), SnapshotError<K, V>> {
        if self.attempts.is_empty() {
            return Err(SnapshotError::Empty);
        }
        let pending: Vec<_> = self
            .attempts
            .iter()
            .enumerate()
            .filter_map(|(i, entry)| entry.is_none().then_some(i as u64))
            .collect();
        if !pending.is_empty() {
            return Err(SnapshotError::Pending(pending));
        }

        let mut current = self.initial.clone();
        let mut active = BTreeMap::new();
        for event in self.history.events() {
            match event {
                Event::Invoke { id, input } => {
                    let attempt = self.attempts[*input].as_ref().expect("complete history");
                    active.insert(*id, attempt.predict(&current));
                }
                Event::Respond { id, response } => {
                    let prediction = active.remove(id).expect("one end per transaction");
                    if prediction.reads != *response {
                        return Err(SnapshotError::Reads {
                            id: *id,
                            expected: prediction.reads,
                            observed: response.clone(),
                        });
                    }
                    // Every transaction still active overlaps this commit.
                    // Compare actual write sets, including same-value writes.
                    for (&other, concurrent) in &active {
                        if let Some(key) = prediction
                            .writes
                            .keys()
                            .find(|key| concurrent.writes.contains_key(*key))
                        {
                            return Err(SnapshotError::WriteConflict {
                                first: *id,
                                second: other,
                                key: key.clone(),
                            });
                        }
                    }
                    current.extend(prediction.writes);
                }
            }
        }
        if current != observed {
            return Err(SnapshotError::FinalState {
                expected: current,
                observed,
            });
        }
        Ok(())
    }
}
