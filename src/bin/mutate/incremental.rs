//! Reuse a whole repeatable catch, never a single Cargo trial.
use super::{BACKEND, Mutation, Options, Outcome, Report, Sandbox, Trial};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{fs::File, io::Read};
use verificable::incremental::{self, Entry, Key, Method};

fn scope(sandbox: &Sandbox, opts: &Options, mutations: &[Mutation]) -> Option<Key> {
    // Standalone evidence and comparisons must still run in full. Suggestions
    // for caught rows require no evidence beyond the repeatable Cargo result.
    if opts.lean || opts.pbt || opts.compare.is_some() {
        return None;
    }
    let mut key = Key::new();
    key.add(BACKEND)
        .add(incremental::workspace(sandbox.pristine())?)
        .add(serde_json::to_vec(opts).ok()?);
    if let Some(path) = &opts.diff {
        let mut diff = File::open(path).ok()?;
        let mut digest = Sha256::new();
        let mut buf = [0; 16 * 1024];
        loop {
            let n = diff.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            digest.update(&buf[..n]);
        }
        key.add(digest.finalize());
    }
    for m in mutations {
        key.add(serde_json::to_vec(m).ok()?);
    }
    Some(key)
}

#[derive(Clone, Copy, Deserialize, PartialEq, Serialize)]
struct Passed {
    tests: usize,
    inventory: [u8; 32],
}

// Only keep a count of detecting tests. Bound the number of redacted names
// we can construct from one record for --compare and the CI validator.
fn encode(original: Passed, detectors: u16) -> Value {
    json!({"status":"caught","original":original,"passes":2,"catches":2,"detectors":detectors})
}

fn decode(value: &Value, expected: Option<Passed>) -> Option<(Passed, Outcome)> {
    let original: Passed = serde_json::from_value(value.get("original")?.clone()).ok()?;
    let detectors = u16::try_from(value.get("detectors")?.as_u64()?).ok()?;
    if detectors == 0
        || usize::from(detectors) > original.tests
        || expected.is_some_and(|prior| prior != original)
        || *value != encode(original, detectors)
    {
        return None;
    }
    let caught = Outcome {
        status: "caught",
        reason: "the same Cargo tests failed with this change twice in a prior run".into(),
        tests: original.tests,
        failed_tests: vec!["<name omitted on reuse>".into(); usize::from(detectors)],
        build: None,
    };
    Some((original, caught))
}

#[derive(Default)]
pub(super) struct Campaign {
    original: Option<Passed>,
    units: Vec<(Entry, Option<Outcome>)>,
}

impl Campaign {
    pub fn lookup(sandbox: &Sandbox, opts: &Options, mutations: &[Mutation]) -> Self {
        let mut campaign = Self::default();
        if !incremental::active() {
            return campaign;
        }
        let scope = scope(sandbox, opts, mutations);
        for m in mutations {
            let key = scope.clone().map(|mut key| {
                key.add(&m.id);
                key
            });
            let mut entry = Entry::new(Method::Mutate, &m.id, key);
            if scope.is_some() {
                let hit =
                    entry
                        .lookup(|v| decode(v, campaign.original))
                        .map(|(original, outcome)| {
                            campaign.original = Some(original);
                            outcome
                        });
                campaign.units.push((entry, hit));
            }
        }
        campaign
    }

    pub fn restore(&mut self, report: &mut Report) -> bool {
        let Some(original) = self.original else {
            return false;
        };
        if self.units.iter().any(|(_, hit)| hit.is_none()) {
            return false;
        }
        report.baseline = Some(Outcome {
            status: "passed",
            reason: "the same Cargo tests passed twice in a prior run".into(),
            tests: original.tests,
            failed_tests: Vec::new(),
            build: None,
        });
        for ((_, hit), row) in self.units.iter_mut().zip(&mut report.mutants) {
            row.cargo = hit.take().expect("all mutations were caught");
        }
        true
    }

    // A partial hit still needs two independent originals. Never combine
    // catches from different test inventories, even with the same test count.
    pub fn check_baseline(&mut self, trial: &Trial, baseline: &mut Outcome) {
        if self.units.is_empty() || baseline.status != "passed" {
            return;
        }
        let Trial::Tests(suites) = trial else { return };
        let mut hash = Sha256::new();
        for suite in suites {
            let (names, ignored) = suite.inventory();
            for group in [names, ignored] {
                hash.update(group.len().to_be_bytes());
                for name in group {
                    hash.update(name.len().to_be_bytes());
                    hash.update(name);
                }
            }
        }
        let original = Passed {
            tests: baseline.tests,
            inventory: hash.finalize().into(),
        };
        if self.original.is_some_and(|prior| prior != original) {
            *baseline = Outcome::new(
                "unstable",
                "Cargo ran different tests than the prior run. Retry with --fresh",
            );
        }
        self.original = Some(original);
    }

    pub fn run(&mut self, index: usize, execute: impl FnOnce() -> Outcome) -> Outcome {
        let Some((entry, hit)) = self.units.get_mut(index) else {
            return execute();
        };
        if let Some(outcome) = hit.take() {
            return outcome;
        }
        let outcome = execute();
        if outcome.status == "caught"
            && let Some(original) = self.original
            && outcome.tests == original.tests
            && (1..=outcome.tests).contains(&outcome.failed_tests.len())
            && let Ok(detectors) = u16::try_from(outcome.failed_tests.len())
        {
            entry.store(&encode(original, detectors));
        }
        outcome
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accept_only_complete_catches_with_one_consistent_inventory() {
        let pass = Passed {
            tests: 2,
            inventory: [1; 32],
        };
        let good = encode(pass, 1);
        assert!(decode(&good, Some(pass)).is_some());
        let other = Passed {
            inventory: [2; 32],
            ..pass
        };
        assert!(decode(&good, Some(other)).is_none());
        for (field, invalid) in [
            ("status", json!("missed")),
            ("passes", json!(1)),
            ("catches", json!(1)),
            ("detectors", json!(0)),
            ("detectors", json!(3)),
            ("original", json!({"tests":2})),
            ("diagnostic", json!("unexpected")),
        ] {
            let mut record = good.clone();
            record[field] = invalid;
            assert!(decode(&record, None).is_none(), "{record}");
        }
    }
}
