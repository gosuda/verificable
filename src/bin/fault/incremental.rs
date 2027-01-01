//! Reuse complete pairs only. An observation depends on the exact original
//! inventory, and each injection on the observed calls and the concrete plan.
use super::{Attempt, Observation, Options, Report, Site, events::Call};
use crate::mutate::cargo::Suite;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use verificable::incremental::{self, Entry, Key, Method};

pub(super) struct Campaign {
    pub key: Option<Key>,
    pending: Vec<(Entry, Value)>,
}

impl Campaign {
    pub fn new(
        options: &Options,
        workspace: Option<[u8; 32]>,
        diff: Option<[u8; 32]>,
        report: &Report,
    ) -> Self {
        // A checkpoint cannot publish partial evidence as a regular success.
        // Always collect fresh inventory on continuation, even on a warm cache.
        let key = workspace
            .filter(|_| {
                incremental::active()
                    && options.resume.is_none()
                    && report.summary.selected == report.summary.eligible
            })
            .map(|workspace| {
                let mut key = Key::new();
                key.add("fault-v2")
                    .add(serde_json::to_vec(options).unwrap())
                    .add(serde_json::to_vec(&diff).unwrap())
                    .add(workspace)
                    .add(serde_json::to_vec(&report.sites).unwrap());
                key
            });
        Self {
            key,
            pending: vec![],
        }
    }

    pub fn stage(&mut self, entry: Option<Entry>, value: impl FnOnce() -> Value) {
        if self.key.is_some()
            && let Some(entry) = entry
        {
            self.pending.push((entry, value()));
        }
    }

    pub fn store(&self) {
        for (entry, value) in &self.pending {
            entry.store(value);
        }
    }
}

pub(super) fn lookup<T>(
    name: &str,
    key: Option<Key>,
    decode: impl FnOnce(&Value) -> Option<T>,
) -> (Option<Entry>, Option<T>) {
    if !incremental::active() {
        return (None, None);
    }
    let mut entry = Entry::new(Method::Fault, name, key);
    let hit = entry.lookup(decode);
    (Some(entry), hit)
}

#[derive(Serialize, Deserialize)]
pub(super) struct Original {
    pub tests: usize,
    pub inventory: [u8; 32],
    #[serde(skip)]
    live: Option<Vec<Suite>>,
}

fn inventory(suites: &[Suite]) -> [u8; 32] {
    let mut hash = Sha256::new();
    for (names, ignored) in suites.iter().map(Suite::inventory) {
        for list in [names, ignored] {
            hash.update(list.len().to_le_bytes());
            for name in list {
                hash.update(name.len().to_le_bytes());
                hash.update(name);
            }
        }
    }
    hash.finalize().into()
}

impl Original {
    pub fn new(tests: usize, suites: Vec<Suite>) -> Self {
        Self {
            tests,
            inventory: inventory(&suites),
            live: Some(suites),
        }
    }

    pub fn matches(&self, suites: &[Suite]) -> bool {
        if let Some(live) = &self.live {
            live.iter()
                .map(Suite::inventory)
                .eq(suites.iter().map(Suite::inventory))
        } else {
            self.tests == suites.iter().map(Suite::ran).sum::<usize>()
                && self.inventory == inventory(suites)
        }
    }

    pub fn value(&self) -> Value {
        json!({"runs": 2, "original_tests": self.tests, "passed": self})
    }

    pub fn restore(value: &Value) -> Option<Self> {
        let original: Self = serde_json::from_value(value.get("passed")?.clone()).ok()?;
        (original.tests > 0 && original.value() == *value).then_some(original)
    }
}

// Compare the raw labels when checking the two fresh runs. Only their
// digests may cross a cache boundary, including in a mixed hit/miss run.
pub(super) fn redact(calls: &mut [Call]) {
    for call in calls {
        if let Some(test) = &mut call.test {
            let digest = Sha256::digest(test.as_bytes());
            test.clear();
            for byte in digest {
                write!(test, "{byte:02x}").unwrap();
            }
        }
    }
}

pub(super) fn observation(summary: &Observation, calls: &[Call]) -> Value {
    json!({"runs": 2, "summary": summary, "calls": calls})
}

pub(super) fn restore_observation(value: &Value, site: &Site, tests: usize) -> Option<Vec<Call>> {
    let rows = value.get("calls")?.as_array()?;
    if !(1..=1024).contains(&rows.len()) {
        return None;
    }
    let mut calls = Vec::with_capacity(rows.len());
    for row in rows {
        let test: Option<String> = serde_json::from_value(row.get("test")?.clone()).ok()?;
        let len: Option<usize> = serde_json::from_value(row.get("len")?.clone()).ok()?;
        let outcome = row.get("outcome")?.as_str()?;
        if !matches!(outcome, "returned" | "operation_error")
            || len.is_some() != site.write
            || (tests > 1 && test.is_none())
            || test.as_ref().is_some_and(|s| {
                s.len() != 64 || !s.bytes().all(|b| matches!(b, b'0'..=b'9'|b'a'..=b'f'))
            })
        {
            return None;
        }
        calls.push(Call {
            nth: calls.len() + 1,
            len,
            outcome: outcome.into(),
            test,
        });
    }
    let summary = Observation::observed(&site.id, &calls);
    (summary.successful != 0 && observation(&summary, &calls) == *value).then_some(calls)
}

pub(super) fn injection(attempt: &Attempt, preceding: &[Call], call: &Call) -> Value {
    let prefix: [u8; 32] = Sha256::digest(serde_json::to_vec(preceding).unwrap()).into();
    json!({"runs": 2, "summary": {"attempted": 1, "injected": 1, "passed": 1},
        "attempt": attempt, "preceding": prefix, "event": call})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restore_requires_the_recorded_calls_to_explain_the_summary() {
        let site = super::super::source::discover(
            "src/lib.rs",
            "pub fn read() -> Result<(), String> { Ok(()) }",
        )
        .unwrap()
        .pop()
        .unwrap();
        let mut calls = [Call {
            nth: 1,
            len: None,
            outcome: "returned".into(),
            test: Some("private_test".into()),
        }];
        redact(&mut calls);
        let record = observation(&Observation::observed(&site.id, &calls), &calls);
        assert!(!record.to_string().contains("private_test"));
        assert_eq!(restore_observation(&record, &site, 2).unwrap(), calls);
        for (path, wrong) in [
            ("/runs", json!(1)),
            ("/summary/id", json!("other")),
            ("/summary/successful", json!(0)),
            ("/calls/0/nth", json!(2)),
            ("/calls/0/len", json!(1)),
            ("/calls/0/outcome", json!("injected")),
            ("/calls/0/test", json!(null)),
            ("/calls/0/test", json!("raw label")),
        ] {
            let mut value = record.clone();
            *value.pointer_mut(path).unwrap() = wrong;
            assert!(restore_observation(&value, &site, 2).is_none(), "{path}");
        }
    }
}
