//! Reuse complete pairs only. An observation depends on the exact original
//! inventory, and each injection on the observed calls and the concrete plan.
use super::{Attempt, Failure, Observation, Options, Report, Site, events::Call, select};
use crate::mutate::cargo::Suite;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fmt::Write as _,
    fs::File,
    io::{Read, Write},
    path::Path,
};
use tempfile::NamedTempFile;
use verificable::incremental::{self, Entry, Key, Method};

// Give the existing selector exactly the bytes in the key, even for a
// patch outside the project. Keep its normal diagnostics on a read error.
fn patch(path: &Path, key: &mut Key) -> Option<NamedTempFile> {
    let file = File::open(path).ok()?;
    let limit = 16 * 1024 * 1024;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    let mut copy = NamedTempFile::new().ok()?;
    copy.write_all(&bytes).ok()?;
    key.add(bytes);
    Some(copy)
}

pub(super) fn discover(
    root: &Path,
    options: &Options,
) -> Result<(Vec<Site>, Option<Key>), Failure> {
    let scan = || Ok((select::sites(root, options)?, None));
    if !options.run || !incremental::active() {
        return scan();
    }
    let mut key = Key::new();
    key.add("fault-v1")
        .add(serde_json::to_vec(options).unwrap());
    if let Some(path) = &options.diff {
        let Some(copy) = patch(path, &mut key) else {
            return scan();
        };
        let mut snapshot = options.clone();
        snapshot.diff = Some(copy.path().into());
        return Ok((select::sites(root, &snapshot)?, Some(key)));
    }
    Ok((select::sites(root, options)?, Some(key)))
}

pub(super) struct Campaign {
    pub key: Option<Key>,
    pending: Vec<(Entry, Value)>,
}

impl Campaign {
    pub fn new(key: Option<Key>, root: &Path, selected: &[Site], report: &Report) -> Self {
        let key = key
            .filter(|_| report.summary.incomplete == 0)
            .and_then(|mut key| {
                key.add(incremental::workspace(root)?)
                    .add(serde_json::to_vec(&report.sites).ok()?)
                    .add(serde_json::to_vec(selected).ok()?);
                Some(key)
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
    inventory: [u8; 32],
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
            inventory: if incremental::active() {
                inventory(&suites)
            } else {
                [0; 32]
            },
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
