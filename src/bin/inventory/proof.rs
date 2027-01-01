//! Reports are never proof inputs. Only an audited library result with an
//! exact, ordered source selection can promote an inventory row to proved.
use super::{
    options::Options,
    source::{Inventory, Row},
};
use crate::output::{
    self,
    goals::{self, OpenGoals},
};
use serde_json::json;
use verificable::{Error, Selected, SelectionReport, Theorem, Verifier, testing::Edition};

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
                let result = verificable::incremental::recheck(|| {
                    verifier.verify_selected_in_edition(&plan.source, Some(&entry.1.name), edition)
                });
                record(
                    &mut inventory.items,
                    plan,
                    std::slice::from_ref(entry),
                    result.and_then(|report| checked(plan, Some(&entry.1), report)),
                );
            }
        } else {
            record(
                &mut inventory.items,
                plan,
                &plan.selected,
                result.and_then(|report| checked(plan, None, report)),
            );
        }
    }
}

fn checked(
    plan: &Plan,
    root: Option<&Selected>,
    result: SelectionReport,
) -> Result<Vec<Theorem>, Error> {
    let mismatch = || Error::Evidence("inventory selection mismatch".into());
    let targets = &result.scan.targets;
    if targets.is_empty()
        || !result.scan.blockers.is_empty()
        || targets.len() != result.theorems.len()
        || !targets
            .iter()
            .zip(&result.theorems)
            .all(|(target, theorem)| {
                target.mode == result.mode
                    && theorem.name == format!("subject.{}.spec.proof", target.extracted)
            })
    {
        return Err(mismatch());
    }

    let mut planned = plan.selected.iter().map(|(_, target)| target);
    let Some(root) = root else {
        if !planned.eq(targets) {
            return Err(mismatch());
        }
        return Ok(result.report.theorems);
    };

    // A named retry also proves every reachable helper. Check the entire
    // closure against the original inventory, but update only the requested row.
    let expected = verificable::scan(&plan.source, Some(&root.name))?;
    if expected != result.scan || !targets.iter().all(|t| planned.any(|p| p == t)) {
        return Err(mismatch());
    }
    let index = targets
        .iter()
        .position(|t| t == root)
        .ok_or_else(mismatch)?;
    Ok(vec![result.theorems[index].clone()])
}

fn row_goals(
    rows: &[Row],
    plan: &Plan,
    index: usize,
    target: &Selected,
    error: &Error,
) -> Option<OpenGoals> {
    let confirmed = error.open_obligations()?;
    let graph = verificable::scan_with_calls(&plan.source, Some(&target.name)).ok()?;
    let base = rows.get(index)?.end.checked_sub(target.end)?;
    let expected = plan
        .selected
        .iter()
        .map(|(i, t)| (&t.name, (*i, t)))
        .collect::<std::collections::HashMap<_, _>>();
    if expected.len() != plan.selected.len() || !graph.targets.contains(target) {
        return None;
    }
    goals::identify(&graph, Some(confirmed), base, |candidate| {
        let &(i, item) = expected.get(&candidate.name)?;
        let row = rows.get(i)?;
        (candidate == item
            && row.file == rows[index].file
            && candidate.end.checked_add(base)? == row.end
            && candidate.start.checked_add(base)? >= row.start)
            .then(|| row.name.clone())
    })
}

fn record(
    rows: &mut [Row],
    plan: &Plan,
    selected: &[(usize, Selected)],
    result: Result<Vec<Theorem>, Error>,
) {
    match result {
        Ok(theorems) => {
            for ((index, target), theorem) in selected.iter().zip(&theorems) {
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
            for (index, target) in selected {
                let open_goals = matches!(error, Error::OpenGoals { .. }).then(|| {
                    row_goals(rows, plan, *index, target, &error).unwrap_or_else(OpenGoals::unknown)
                });
                let row = &mut rows[*index];
                row.open_goals = open_goals;
                row.status = status;
                row.reason = info["message"].as_str().map(str::to_owned);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use verificable::{Mode, Report, scan};

    const SOURCE: &str = "
        pub fn price(n:u8)->u8 { cap(n) }
        pub fn overflow(n:u8)->u8 { n+1 }
        pub fn quote(n:u8)->u8 { price(n) }
        pub fn cap(n:u8)->u8 { if n>10 {10} else {n} }
    ";

    fn plan() -> Plan {
        let targets = scan(SOURCE, None).unwrap().targets;
        assert_eq!(targets.len(), 4);
        Plan {
            source: SOURCE.into(),
            selected: targets.into_iter().enumerate().collect(),
        }
    }

    fn report(root: Option<&str>) -> SelectionReport {
        let scan = scan(SOURCE, root).unwrap();
        let theorems = scan
            .targets
            .iter()
            .enumerate()
            .map(|(i, t)| Theorem {
                name: format!("subject.{}.spec.proof", t.extracted),
                conditions: i + 1,
                axioms: vec![],
            })
            .collect();
        SelectionReport {
            scan,
            report: Report {
                mode: Mode::PanicFreedom,
                theorems,
                rungs: vec![],
            },
        }
    }

    #[test]
    fn retry_records_only_the_requested_proof_in_source_order() {
        let plan = plan();
        assert_eq!(checked(&plan, None, report(None)).unwrap().len(), 4);
        for (_, target) in &plan.selected {
            let evidence = report(Some(&target.name));
            let expected = format!("subject.{}.spec.proof", target.name);
            let one = checked(&plan, Some(target), evidence).unwrap();
            assert_eq!(one.len(), 1);
            assert_eq!(one[0].name, expected);
            if target.name == "quote" {
                assert_eq!(one[0].conditions, 2);
            }
        }
    }

    #[test]
    fn retry_rejects_missing_reordered_or_changed_helpers_and_extra_proofs() {
        let mut plan = plan();
        let quote = plan.selected[2].1.clone();
        assert_eq!(quote.name, "quote");
        let exact = || report(Some("quote"));
        let mut missing = exact();
        missing.scan.targets.pop();
        missing.report.theorems.pop();
        let mut reordered = exact();
        reordered.scan.targets.swap(0, 2);
        reordered.report.theorems.swap(0, 2);
        let mut changed = exact();
        changed.report.theorems[0].name = "subject.overflow.spec.proof".into();
        for evidence in [
            missing,
            reordered,
            changed,
            report(None),
            report(Some("price")),
        ] {
            assert!(matches!(
                checked(&plan, Some(&quote), evidence),
                Err(Error::Evidence(_))
            ));
        }
        plan.selected[0].1.start += 1;
        assert!(checked(&plan, Some(&quote), exact()).is_err());
        assert!(checked(&plan, None, report(None)).is_err());
    }
}
