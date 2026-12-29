//! Run a finite Lean model on the ordinary deterministic scheduler.
//!
//! Construct a `Schedule.Model` in Lean with a total list of candidate actions,
//! a pure `step : State → Action → Option State`, and an injective snapshot.
//! `none` disables an action. `graph` tabulates the reachable steps and fails
//! if its state budget runs out. Give the fresh output to [Graph::from_export].
//! [Graph::explore] keeps complete paths including explicit terminal failures.
//! Replay a [Recording::encode] string on a fresh graph with [Graph::replay].
//! Send just [Recording::choices] to Lean's `Model.replay` and require its
//! result to equal [Recording::observations] for a direct step-by-step check.
//!
//! The caller runs trusted Lean code and supplies the actual sources and inputs.
//! A fingerprint detects stale recordings, it does not authenticate an exporter.
//! See `lean/Schedule.lean` and `examples/lean_schedule` in the source checkout.
use super::{Decision, Model, Outcome, Run, explore_with, replay};
use crate::dependencies::sha256;
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};

#[cfg(test)]
mod tests;

/// The Lean half of the adapter, usable in a caller's own Lean project.
pub const SOURCE: &str = include_str!("../../../lean/Schedule.lean");

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("invalid Lean schedule JSON: {0}")]
    Json(#[from] serde_json::Error),
    #[error("invalid Lean schedule graph: {0}")]
    Graph(&'static str),
    #[error("schedule search was interrupted or sampled")]
    Incomplete,
    #[error("recording belongs to a different source, input or graph")]
    Stale,
    #[error("recorded decisions, snapshots or outcome diverged")]
    Diverged,
}

#[derive(Debug)]
struct Node {
    snapshot: String,
    next: BTreeMap<String, usize>,
    failed: bool,
}

/// A closed transition table. Row zero is the initial state.
#[derive(Debug)]
pub struct Graph {
    identity: String,
    nodes: Vec<Node>,
}

// Rows include the enabled set and one destination per action, including
// explicit nulls for disabled actions. Arrays avoid ambiguous duplicate keys.
type Row = (String, bool, bool, Vec<String>, Vec<Option<usize>>);
type Choices = Vec<(Vec<String>, String)>;
type Observations = (Choices, Vec<String>, bool);

impl Graph {
    /// Supply the exact model sources (including local imports), exact input
    /// bytes and the fresh output of `Schedule.Model.graph` for that input.
    pub fn from_export(source: &[u8], input: &[u8], export: &str) -> Result<Self, Error> {
        let (labels, rows): (Vec<String>, Vec<Row>) = serde_json::from_str(export)?;
        if rows.is_empty() {
            return Err(Error::Graph("missing initial state"));
        }
        let unique = labels.iter().collect::<BTreeSet<_>>();
        if labels.iter().any(String::is_empty) || unique.len() != labels.len() {
            return Err(Error::Graph("empty or conflicting action label"));
        }
        let size = rows.len();
        let mut snapshots = BTreeSet::new();
        let mut nodes = Vec::with_capacity(size);
        for (snapshot, done, failed, ready, targets) in &rows {
            if !snapshots.insert(snapshot) {
                return Err(Error::Graph("conflicting state snapshots"));
            }
            if targets.len() != labels.len() {
                return Err(Error::Graph("missing or extra action column"));
            }
            let mut next = BTreeMap::new();
            for (label, target) in labels.iter().zip(targets) {
                if let Some(i) = target {
                    if *i >= size {
                        return Err(Error::Graph("missing destination state"));
                    }
                    next.insert(label.clone(), *i);
                }
            }
            if next.keys().ne(ready) {
                return Err(Error::Graph("runnable set disagrees with transitions"));
            }
            if *done != next.is_empty() || (*failed && !done) {
                return Err(Error::Graph("inconsistent or blocked state"));
            }
            nodes.push(Node {
                snapshot: snapshot.clone(),
                next,
                failed: *failed,
            });
        }
        if nodes[0].failed {
            return Err(Error::Graph("failure before the first step"));
        }
        let mut seen = vec![false; size];
        let mut pending = vec![0];
        while let Some(i) = pending.pop() {
            if !seen[i] {
                seen[i] = true;
                pending.extend(nodes[i].next.values().copied());
            }
        }
        if seen.contains(&false) {
            return Err(Error::Graph("unreachable state"));
        }
        // Fixed-width hashes keep distinct input boundaries unambiguous.
        let parts = [SOURCE.as_bytes(), source, input, export.as_bytes()];
        let identity = sha256(parts.map(sha256).concat().as_bytes());
        Ok(Self { identity, nodes })
    }

    /// Start a fresh cursor for [super::run] or [super::explore_with].
    pub fn start(&self) -> Cursor<'_> {
        Cursor {
            graph: self,
            visited: vec![0],
        }
    }

    /// Return every schedule, refusing sampled, blocked or overlong searches.
    /// Inspect [Recording::failed] even when the search was exhaustive.
    pub fn explore(&self) -> Result<Vec<Recording>, Error> {
        let mut paths = Vec::new();
        let search = explore_with(
            || self.start(),
            |cursor, run| paths.push(cursor.record(run)),
        );
        if !search.exhaustive() {
            return Err(Error::Incomplete);
        }
        paths.into_iter().collect()
    }

    /// Recheck every runnable set, choice, state (including both ends) and
    /// verdict. A raw scheduler trace alone cannot detect a changed input.
    pub fn replay(&self, encoded: &str) -> Result<Recording, Error> {
        let (identity, (choices, states, failed)): (String, Observations) =
            serde_json::from_str(encoded)?;
        if self.identity != identity {
            return Err(Error::Stale);
        }
        if choices.len() > super::STEPS {
            return Err(Error::Incomplete);
        }
        let trace: Vec<_> = choices
            .iter()
            .map(|(ready, chosen)| Decision {
                runnable: ready.iter().map(String::as_str).collect(),
                chosen: chosen.as_str(),
            })
            .collect();
        let mut cursor = self.start();
        let run = replay(&mut cursor, &trace);
        let actual = cursor.record(&run)?;
        if actual.states != states || actual.failed != failed {
            return Err(Error::Diverged);
        }
        Ok(actual)
    }
}

/// The scheduler distinguishes a modeled violation from an invalid manual step.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Violation,
    Disabled,
}

pub struct Cursor<'g> {
    graph: &'g Graph,
    visited: Vec<usize>,
}

impl<'g> Cursor<'g> {
    fn node(&self) -> &'g Node {
        &self.graph.nodes[*self.visited.last().expect("initial state")]
    }

    pub fn snapshot(&self) -> &'g str {
        &self.node().snapshot
    }

    fn record(&self, run: &Run<&str, Failure>) -> Result<Recording, Error> {
        let failed = match run.outcome {
            Outcome::Complete => false,
            Outcome::Failed(Failure::Violation) => true,
            Outcome::Diverged(_) | Outcome::Failed(Failure::Disabled) => {
                return Err(Error::Diverged);
            }
            Outcome::StepLimit | Outcome::Blocked => return Err(Error::Incomplete),
        };
        let choices = run
            .trace
            .iter()
            .map(|d| {
                (
                    d.runnable.iter().map(|&s| s.to_owned()).collect(),
                    d.chosen.to_owned(),
                )
            })
            .collect();
        let states = self
            .visited
            .iter()
            .map(|&i| self.graph.nodes[i].snapshot.clone())
            .collect();
        Ok(Recording {
            identity: self.graph.identity.clone(),
            choices,
            states,
            failed,
        })
    }
}

impl<'g> Model for Cursor<'g> {
    type Id = &'g str;
    type Failure = Failure;

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        let next = &self.node().next;
        (!next.is_empty()).then(|| next.keys().map(String::as_str).collect())
    }

    fn step(&mut self, id: Self::Id) -> Result<(), Failure> {
        let &target = self.node().next.get(id).ok_or(Failure::Disabled)?;
        self.visited.push(target);
        if self.node().failed {
            Err(Failure::Violation)
        } else {
            Ok(())
        }
    }
}

/// One complete run, including the initial state and every intermediate state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Recording {
    identity: String,
    choices: Choices,
    states: Vec<String>,
    failed: bool,
}

impl Recording {
    pub fn choices(&self) -> Vec<&str> {
        self.choices
            .iter()
            .map(|(_, chosen)| chosen.as_str())
            .collect()
    }

    pub fn states(&self) -> &[String] {
        &self.states
    }

    pub fn failed(&self) -> bool {
        self.failed
    }

    /// Compare with the JSON returned by Lean's `Schedule.Model.replay`.
    pub fn observations(&self) -> Value {
        json!([self.choices, self.states, self.failed])
    }

    /// Save this string for [Graph::replay] after regenerating the graph.
    pub fn encode(&self) -> String {
        json!([self.identity, self.observations()]).to_string()
    }
}
