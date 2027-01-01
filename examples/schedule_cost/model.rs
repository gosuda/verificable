//! Fixed logical worker IDs. All events and faults are deterministic.
use serde::{Deserialize, Serialize};
use verificable::testing::schedule::{
    Model, Outcome,
    reduction::{self, Access},
};

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Workload {
    Counter {
        workers: usize,
        events: usize,
        keys: usize,
    },
    First {
        workers: usize,
    },
    Retry {
        workers: usize,
    },
    Cancel,
}

// The terminal observation is the vector of counters, first worker,
// charges per request, or wakeup reason. Per-worker logs also serve as
// program counters. Independent events preserve each other's observations.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct State {
    work: Workload,
    broken: bool,
    recent: Option<usize>,
    pub values: Vec<u8>,
    pub log: Vec<Vec<u8>>,
}

impl State {
    pub fn new(work: Workload, broken: bool) -> Self {
        let (n, keys) = match work {
            Workload::Counter {
                workers,
                events,
                keys,
            } => {
                assert!((2..=8).contains(&events) && (1..=workers).contains(&keys));
                (workers, keys)
            }
            Workload::First { workers } => (workers, 1),
            Workload::Retry { workers } => (workers, workers),
            Workload::Cancel => (3, 1),
        };
        assert!((2..=8).contains(&n));
        Self {
            work,
            broken,
            recent: None,
            values: vec![0; keys],
            log: vec![Vec::new(); n],
        }
    }

    fn events(&self, i: usize) -> usize {
        match self.work {
            Workload::Counter { events, .. } => events,
            Workload::First { .. } => 3,
            Workload::Retry { .. } if i == 0 => 2,
            _ => 1,
        }
    }

    pub fn violation(&self, outcome: &Outcome<&'static str>) -> Option<&'static str> {
        match *outcome {
            Outcome::Failed(kind) => Some(kind),
            Outcome::Blocked => Some("blocked"),
            // A terminal monitor, outside step(). No independent increment
            // can fail just because the other worker happened to finish first.
            Outcome::Complete
                if matches!(self.work, Workload::Counter { .. })
                    && self.values.iter().sum::<u8>() as usize != self.log.len() =>
            {
                Some("lost_update")
            }
            _ => None,
        }
    }
}

impl Model for State {
    type Id = usize;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<usize>> {
        let mut unfinished = false;
        let mut ready = Vec::new();
        for (i, history) in self.log.iter().enumerate() {
            if history.len() < self.events(i) {
                unfinished = true;
                match self.work {
                    Workload::Retry { .. } if i != 0 && self.log[0].is_empty() => {}
                    Workload::Cancel if i == 2 && self.values[0] == 0 => {}
                    _ => ready.push(i),
                }
            }
        }
        unfinished.then_some(ready)
    }

    fn step(&mut self, i: usize) -> Result<(), Self::Failure> {
        match self.work {
            Workload::Counter { events, keys, .. } => {
                let counter = &mut self.values[i % keys];
                if self.log[i].len() + 1 == events {
                    // Replacing the atomic increment with a stale store loses updates.
                    let base = if self.broken {
                        self.log[i][events - 2]
                    } else {
                        *counter
                    };
                    *counter = base + 1;
                }
                self.log[i].push(*counter);
            }
            Workload::First { workers } => {
                let first = self.values[0] == 0;
                if first {
                    self.values[0] = (i + 1) as u8;
                }
                self.log[i].push(self.values[0]);
                if self.broken && first && i == workers - 1 {
                    return Err("last_worker_first");
                }
            }
            Workload::Retry { .. } => {
                // Tick 0 delivers request 0 and loses its response. At tick 1
                // its timeout retries the same ID, tied with all other arrivals.
                // The defective receiver remembers only the last processed ID.
                let seen = if self.broken {
                    self.recent == Some(i)
                } else {
                    self.values[i] > 0
                };
                if !seen {
                    self.values[i] += 1;
                }
                self.recent = Some(i);
                self.log[i].push(self.values[i]);
                if self.values[i] > 1 {
                    return Err("double_charge");
                }
            }
            Workload::Cancel => {
                // A reply (0) or cancellation (1) should wake waiter 2.
                // A lost cancellation wakeup suppresses the late reply too.
                if i == 0 && self.log[1].is_empty() {
                    self.values[0] = 1;
                } else if i == 1 && self.log[0].is_empty() && !self.broken {
                    self.values[0] = 2;
                }
                self.log[i].push(self.values[0]);
            }
        }
        Ok(())
    }
}

impl reduction::Model for State {
    type Key = usize;

    fn access(&self, i: usize) -> Access<usize> {
        match self.work {
            Workload::Counter { keys, events, .. } if self.log[i].len() + 1 == events => {
                Access::Write(i % keys)
            }
            Workload::Counter { keys, .. } => Access::Read(i % keys),
            // The first step sets an order-sensitive monitor. Its value
            // is immutable thereafter and later events are worker-local.
            Workload::First { .. } if self.values[0] == 0 => Access::Unknown,
            Workload::First { .. } => Access::Write(i),
            // Clocks, faults and changes to another worker's enabledness.
            Workload::Retry { .. } | Workload::Cancel => Access::Unknown,
        }
    }
}
