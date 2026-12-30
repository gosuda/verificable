//! Reports are never proof inputs. Only a fresh library result with an
//! exact, ordered source selection can promote an inventory row to proved.
use super::{
    options::Options,
    source::{Inventory, Row},
};
use crate::output;
use serde_json::json;
use verificable::{Error, Selected, SelectionReport, Verifier, testing::Edition};

pub(super) struct Plan {
    pub source: String,
    pub selected: Vec<(usize, Selected)>,
}

pub(super) fn prove(inventory: &mut Inventory, edition: &str, opts: &Options) {
    let Some(edition) = Edition::named(edition) else {
        return;
    };
    let mut verifier = Verifier::default();
    if let Some(seconds) = opts.timeout {
        verifier.timeout = seconds;
    }
    for plan in &inventory.plans {
        let result = verifier.verify_selected_in_edition(&plan.source, None, edition);
        if matches!(result, Err(Error::OpenGoals { .. })) && plan.selected.len() > 1 {
            // A failed batch supplies no theorems. Retry each independently
            // selectable item rather than assigning the open goal to all of them.
            for entry in &plan.selected {
                let result =
                    verifier.verify_selected_in_edition(&plan.source, Some(&entry.1.name), edition);
                record(&mut inventory.items, std::slice::from_ref(entry), result);
            }
        } else {
            record(&mut inventory.items, &plan.selected, result);
        }
    }
}

fn matches(expected: &[(usize, Selected)], result: &SelectionReport) -> bool {
    !expected.is_empty()
        && result.scan.blockers.is_empty()
        && expected.len() == result.scan.targets.len()
        && expected.len() == result.theorems.len()
        && expected
            .iter()
            .zip(&result.scan.targets)
            .zip(&result.theorems)
            .all(|(((_, before), after), theorem)| {
                before.name == after.name
                    && before.start == after.start
                    && before.end == after.end
                    && before.extracted == after.extracted
                    && before.method == after.method
                    && before.normalized_postcondition == after.normalized_postcondition
                    && before.types == after.types
                    && before.mode == after.mode
                    && after.mode == result.mode
                    && before.precondition == after.precondition
                    && before.requires == after.requires
                    && theorem.name == format!("subject.{}.spec.proof", after.extracted)
            })
}

fn record(
    rows: &mut [Row],
    selected: &[(usize, Selected)],
    result: Result<SelectionReport, Error>,
) {
    let result = result.and_then(|report| {
        if matches(selected, &report) {
            Ok(report)
        } else {
            Err(Error::Evidence("inventory selection mismatch".into()))
        }
    });
    match result {
        Ok(report) => {
            for ((index, target), theorem) in selected.iter().zip(&report.theorems) {
                let row = &mut rows[*index];
                row.status = "proved";
                row.proved = true;
                row.proof = Some(json!({
                    "name": theorem.name,
                    "method": target.method,
                    "goals": theorem.conditions,
                    "closed_by": output::closer(theorem),
                    "axioms": theorem.axioms,
                    "correspondence": output::correspondence(target),
                    "normalized_postcondition": target.normalized_postcondition,
                    "replayed": true,
                }));
            }
        }
        Err(error) => {
            let status = match error {
                Error::OpenGoals { .. } => "open_goals",
                Error::Timeout(_) => "timeout",
                Error::Input(_) | Error::Syntax(_) => "unverified",
                _ => "tool_error",
            };
            let info = output::diagnostic(&error);
            for (index, _) in selected {
                let row = &mut rows[*index];
                row.status = status;
                row.reason = info["message"].as_str().map(str::to_owned);
            }
        }
    }
}
