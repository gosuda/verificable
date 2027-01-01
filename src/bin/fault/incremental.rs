//! Reuse complete pairs only. An observation depends on the exact original
//! inventory, and each injection on the observed calls and the concrete plan.
use super::{
    Attempt, Observation, Options, Report, Site,
    events::{Call, MAX_CALLS},
    report::MAX_BYTES,
    resume,
};
use crate::mutate::cargo::Suite;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use verificable::incremental::{self, Entry, Key, Method};

pub(super) struct Campaign {
    pub key: Option<Key>,
    pending: Vec<(Entry, Box<[u8]>)>,
    available: usize,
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
                key.add("fault-v3")
                    .add(serde_json::to_vec(options).unwrap())
                    .add(serde_json::to_vec(&diff).unwrap())
                    .add(workspace)
                    .add(serde_json::to_vec(&report.sites).unwrap());
                key
            });
        Self {
            key,
            pending: vec![],
            // Cache receipts include the event and prefix digest absent from
            // a report row. Bound all staged receipts, including observations
            // from many sites that ultimately produce no matching plans.
            available: 4 * MAX_BYTES,
        }
    }

    pub fn stage(&mut self, entry: Option<Entry>, value: impl FnOnce() -> Value) {
        if self.key.is_some()
            && self.available != 0
            && let Some(entry) = entry
        {
            let bytes = serde_json::to_vec(&value()).unwrap();
            if let Some(left) = self.available.checked_sub(bytes.len()) {
                self.available = left;
                self.pending.push((entry, bytes.into_boxed_slice()));
            }
        }
    }

    pub fn store(&self) {
        for (entry, bytes) in &self.pending {
            entry.store(&serde_json::from_slice(bytes).unwrap());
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
    #[serde(skip)]
    binaries: Option<Vec<String>>,
}

fn inventory(suites: &[Suite], binaries: Option<&[String]>) -> [u8; 32] {
    let mut hash = Sha256::new_with_prefix(b"verificable.fault.inventory.v2\0");
    hash.update(suites.len().to_le_bytes());
    hash.update([u8::from(binaries.is_some())]);
    for binary in binaries.unwrap_or_default() {
        hash.update(binary.len().to_le_bytes());
        hash.update(binary);
    }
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
    pub fn new(tests: usize, suites: Vec<Suite>, binaries: Option<Vec<String>>) -> Self {
        Self {
            tests,
            inventory: inventory(&suites, binaries.as_deref()),
            live: Some(suites),
            binaries,
        }
    }

    pub fn matches(&self, suites: &[Suite], binaries: Option<&[String]>) -> bool {
        if let Some(live) = &self.live {
            self.binaries.as_deref() == binaries
                && live
                    .iter()
                    .map(Suite::inventory)
                    .eq(suites.iter().map(Suite::inventory))
        } else {
            self.tests == suites.iter().map(Suite::ran).sum::<usize>()
                && self.inventory == inventory(suites, binaries)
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

// Compare raw labels and executable names in each fresh pair. Bind both
// to the digest used for injection, cache hits and resume. Neither raw
// name may cross a cache boundary, including in a mixed hit/miss run.
pub(super) fn redact(calls: &mut [Call]) {
    for group in calls.chunk_by_mut(|a, b| a.test == b.test && a.binary == b.binary) {
        let Some(test) = &group[0].test else {
            continue;
        };
        let mut hash = Sha256::new_with_prefix(b"verificable.fault.caller.v2\0");
        hash.update(group[0].binary.as_deref().unwrap_or_default());
        hash.update([0]);
        hash.update(test.as_bytes());
        let caller = resume::hex(&hash.finalize());
        for call in group {
            call.binary = None;
            call.test = Some(caller.clone());
        }
    }
}

pub(super) fn observation(summary: &Observation, calls: &[Call]) -> Value {
    // Long loops commonly repeat the same call thousands of times. Preserve
    // each ordinal in the digest while keeping the cache record under 1 MiB
    // for such traces. The storage layer still bounds irregular records.
    let rows = calls
        .chunk_by(|a, b| a.test == b.test && a.len == b.len && a.outcome == b.outcome)
        .map(|group| {
            let mut row = json!(group[0]);
            row["count"] = json!(group.len());
            row
        })
        .collect::<Vec<_>>();
    let mut record = json!({"runs": 2, "summary": summary});
    record["calls"] = Value::Array(rows);
    record
}

pub(super) fn restore_observation(value: &Value, site: &Site, tests: usize) -> Option<Vec<Call>> {
    let rows = value.get("calls")?.as_array()?;
    if !(1..=MAX_CALLS).contains(&rows.len()) {
        return None;
    }
    let mut calls = Vec::with_capacity(rows.len());
    for row in rows {
        let count = usize::try_from(row.get("count")?.as_u64()?).ok()?;
        if count == 0 || count > MAX_CALLS - calls.len() || row["nth"] != calls.len() + 1 {
            return None;
        }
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
        for _ in 0..count {
            calls.push(Call {
                nth: calls.len() + 1,
                len,
                outcome: outcome.into(),
                test: test.clone(),
                binary: None,
            });
        }
    }
    let summary = Observation::observed(&site.id, &calls);
    (summary.successful != 0 && observation(&summary, &calls) == *value).then_some(calls)
}

// Plans for one site are visited in ordinal order. Hash the JSON prefix
// once, even across several actions at one ordinal or a long cache hit run.
pub(super) struct Prefix {
    hash: Sha256,
    seen: usize,
}

impl Prefix {
    pub fn new() -> Self {
        Self {
            hash: Sha256::new_with_prefix(b"["),
            seen: 0,
        }
    }

    pub fn digest(&mut self, preceding: &[Call]) -> [u8; 32] {
        for call in &preceding[self.seen..] {
            if self.seen != 0 {
                self.hash.update(b",");
            }
            self.hash.update(serde_json::to_vec(call).unwrap());
            self.seen += 1;
        }
        self.hash.clone().chain_update(b"]").finalize().into()
    }
}

pub(super) fn injection(attempt: &Attempt, prefix: [u8; 32], call: &Call) -> Value {
    json!({"runs": 2, "summary": {"attempted": 1, "injected": 1, "passed": 1},
        "attempt": attempt, "preceding": prefix, "event": call})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_staging_budget_only_limits_optional_cache_writes() {
        let mut cache = Campaign {
            key: Some(Key::new()),
            pending: vec![],
            available: 4,
        };
        let entry = || Some(Entry::new(Method::Fault, "test", None));
        cache.stage(entry(), || json!({"large": true}));
        assert!(cache.pending.is_empty());
        cache.stage(entry(), || json!(true));
        assert_eq!(cache.pending.len(), 1);
        assert_eq!(cache.available, 0);
        cache.stage(entry(), || panic!("no room for another cache record"));
        assert!(cache.key.is_some());
    }

    #[test]
    fn a_large_cached_trace_binds_the_binary_as_well_as_the_test_name() {
        let site = super::super::source::discover(
            "src/lib.rs",
            "pub fn read() -> Result<(), String> { Ok(()) }",
        )
        .unwrap()
        .pop()
        .unwrap();
        let mut calls: Vec<_> = (1..=MAX_CALLS)
            .map(|nth| Call {
                nth,
                len: None,
                outcome: "returned".into(),
                test: Some("t".into()),
                binary: Some("one".into()),
            })
            .collect();
        let mut other = calls[MAX_CALLS - 1].clone();
        other.binary = Some("two".into());
        redact(&mut calls);
        redact(std::slice::from_mut(&mut other));
        assert_ne!(other.test, calls[MAX_CALLS - 1].test);
        assert!(calls.iter().all(|call| call.binary.is_none()));
        let mut prefix = Prefix::new();
        for n in [0, 1, 1024, 1024, MAX_CALLS - 1] {
            let expected: [u8; 32] =
                Sha256::digest(serde_json::to_vec(&calls[..n]).unwrap()).into();
            assert_eq!(prefix.digest(&calls[..n]), expected);
        }
        let summary = Observation::observed(&site.id, &calls);
        let mut record = observation(&summary, &calls);
        assert_eq!(record["calls"].as_array().unwrap().len(), 1);
        assert_eq!(record["calls"][0]["count"], MAX_CALLS);
        assert!(record.to_string().len() < 1024);
        assert_eq!(restore_observation(&record, &site, 2).unwrap(), calls);
        record["calls"][0]["test"] = json!(other.test);
        assert!(restore_observation(&record, &site, 2).is_none());
        record["calls"] = Value::Array(vec![Value::Null; MAX_CALLS + 1]);
        assert!(restore_observation(&record, &site, 2).is_none());
    }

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
            binary: Some("private_binary".into()),
        }];
        redact(&mut calls);
        let record = observation(&Observation::observed(&site.id, &calls), &calls);
        assert!(!record.to_string().contains("private_test"));
        assert!(!record.to_string().contains("private_binary"));
        assert_eq!(restore_observation(&record, &site, 2).unwrap(), calls);
        for (path, wrong) in [
            ("/runs", json!(1)),
            ("/summary/id", json!("other")),
            ("/summary/successful", json!(0)),
            ("/calls/0/nth", json!(2)),
            ("/calls/0/count", json!(0)),
            ("/calls/0/count", json!(u64::MAX)),
            ("/calls/0/count", Value::Null),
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
