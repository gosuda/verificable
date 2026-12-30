//! Reuse only the outcome of a complete direct test. Selection, method
//! requirements, contract headers, diagnostics and proof scope stay fresh.
mod inputs;
#[cfg(test)]
mod tests;

use super::{
    Generation, Method, MethodRun, MethodStatus, Status, TestReport, TestTarget, Tester,
    analyze::{File, Function},
};
use crate::incremental::{Entry, Method as Check, active};
use inputs::{Batch, Domain, Inputs};
use serde_json::{Value, json};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Work {
    pub batches: Vec<Vec<usize>>,
    pending: Vec<(usize, Entry, Domain)>,
}

impl Work {
    pub fn new(
        tester: &Tester,
        source: &str,
        file: &File,
        selected: &[&Function],
        runnable: Vec<usize>,
        report: &mut TestReport,
        sample: bool,
    ) -> Self {
        if !active() {
            return Self {
                batches: vec![runnable],
                ..Self::default()
            };
        }

        let inputs = Inputs::new(tester, source, file, sample);
        let mut work = Self::default();
        let mut groups = BTreeMap::new();
        for i in runnable {
            let target = &mut report.targets[i];
            let request = inputs.as_ref().and_then(|p| p.request(selected[i], target));
            let (key, batch, domain) = match request {
                Some((key, batch, domain)) => (Some(key), batch, Some(domain)),
                None => (None, Batch::Bypass, None),
            };
            let mut entry = Entry::new(Check::Pbt, &target.name, key);
            if let Some(domain) = domain {
                if let Some(run) = entry.lookup(|v| decode(v, target, domain)) {
                    // execute::check reports filtering for an enumeration,
                    // even if sampling could have used the precondition.
                    if target.generation.is_some() && run.guided == 0 {
                        target.generation = Some(Generation::Filter);
                    }
                    target.methods[0] = run;
                    target.status = Status::Tested;
                    continue;
                }
                work.pending.push((i, entry, domain));
            }
            let group = groups.entry(batch).or_insert_with(|| {
                work.batches.push(Vec::new());
                work.batches.len() - 1
            });
            work.batches[*group].push(i);
        }
        work
    }

    pub fn store(&self, report: &TestReport) {
        for (i, entry, domain) in &self.pending {
            let target = &report.targets[*i];
            if target.status == Status::Tested
                && target.failure.is_none()
                && target.reason.is_none()
                && let [run] = target.methods.as_slice()
                && complete(run, target, *domain)
            {
                entry.store(&encode(run));
            }
        }
    }
}

fn complete(run: &MethodRun, target: &TestTarget, domain: Domain) -> bool {
    run.method == Method::Pbt
        && run.status == MethodStatus::Passed
        && run.reason.is_none()
        && run.orders.is_none()
        && run.waits.is_none()
        && run.dropped_waits.is_none()
        && run.unchecked == 0
        && run.inputs > 0
        && (!run.exhaustive || target.max_length.is_none())
        && (target.requires || run.filtered == 0)
        && (run.guided == 0
            || matches!(
                target.generation,
                Some(Generation::Direct | Generation::Partial)
            ))
        && run.guided <= run.attempts
        && run
            .inputs
            .checked_add(run.filtered)
            .and_then(|n| n.checked_add(run.duplicates))
            == Some(run.attempts)
        && domain.accepts(run)
}

// Never persist the subject, inputs, target.uses, notes or diagnostics.
fn encode(run: &MethodRun) -> Value {
    json!({
        "method": "pbt", "status": "passed",
        "inputs": run.inputs, "filtered": run.filtered, "attempts": run.attempts,
        "duplicates": run.duplicates, "guided": run.guided, "exhaustive": run.exhaustive,
    })
}

fn decode(value: &Value, target: &TestTarget, domain: Domain) -> Option<MethodRun> {
    let run = MethodRun {
        status: MethodStatus::Passed,
        inputs: value["inputs"].as_u64()?,
        filtered: value["filtered"].as_u64()?,
        attempts: value["attempts"].as_u64()?,
        duplicates: value["duplicates"].as_u64()?,
        guided: value["guided"].as_u64()?,
        exhaustive: value["exhaustive"].as_bool()?,
        ..MethodRun::new(Method::Pbt)
    };
    (complete(&run, target, domain) && encode(&run) == *value).then_some(run)
}
