//! Reuse only the outcome of a complete direct test. Selection, method
//! requirements, contract headers, diagnostics and proof scope stay fresh.
mod inputs;
#[cfg(test)]
mod tests;

use super::{
    Generation, Method, MethodRun, MethodStatus, Status, TestReport, TestTarget, Tester,
    analyze::{File, Function},
    program,
};
use crate::incremental::{Entry, Method as Check, active};
use inputs::{Domain, Inputs};
use serde_json::{Value, json};

pub(super) struct Work {
    pub direct: Vec<usize>,
    pub tasks: Vec<usize>,
    pub hints: program::Hints,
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
        let (tasks, direct): (Vec<usize>, Vec<usize>) = runnable
            .iter()
            .partition(|&&i| selected[i].plan.as_ref().is_ok_and(|p| p.overlap.is_some()));
        let hints = program::hints(source, file, direct.iter().map(|&i| selected[i]), None);
        let mut work = Self {
            direct,
            tasks,
            hints,
            pending: Vec::new(),
        };
        if !active() {
            return work;
        }

        let inputs = Inputs::new(tester, source, file, sample);
        for i in runnable {
            let target = &mut report.targets[i];
            let (key, domain) = inputs
                .as_ref()
                .and_then(|p| p.request(selected[i], target, &work.hints))
                .unzip();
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
        }
        work.direct
            .retain(|&i| report.targets[i].status == Status::Incomplete);
        work
    }

    pub fn is_empty(&self) -> bool {
        self.direct.is_empty() && self.tasks.is_empty()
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
