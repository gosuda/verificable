//! Inspect only the declarations returned by this exact verification.
use std::collections::{HashMap, HashSet};
use verificable::{Error, SelectionReport, inspect::Inspection};

/// The library checks the per-component declaration plan. Compare the
/// assembled result against the final selection before printing any part.
pub(crate) fn check(
    selection: &SelectionReport,
    inspection: Option<&Inspection>,
) -> Result<(), Error> {
    let mismatch = || Error::Evidence("inspection differs from the verification report".into());
    let SelectionReport { scan, report } = selection;
    let mut targets = HashMap::new();
    if scan.targets.is_empty() || scan.targets.len() != report.theorems.len() {
        return Err(mismatch());
    }
    for (target, theorem) in scan.targets.iter().zip(&report.theorems) {
        let name = target.extracted.as_str();
        if theorem.name != format!("subject.{name}.spec.proof")
            || targets
                .insert(name, (theorem, false, false, 0usize))
                .is_some()
        {
            return Err(mismatch());
        }
    }
    let mut seen = HashSet::new();
    for row in &inspection.ok_or_else(mismatch)?.declarations {
        let (theorem, spec, correct, goals) =
            targets.get_mut(row.target.as_str()).ok_or_else(mismatch)?;
        if !seen.insert((&row.target, &row.name)) {
            return Err(mismatch());
        }
        match row.role {
            "spec_proof" if row.name == theorem.name && row.kind == "theorem" => *spec = true,
            "source_correct"
                if row.name == format!("Verificable.Source.{}.correct", row.target)
                    && row.kind == "theorem" =>
            {
                *correct = true
            }
            "spec_proof" | "source_correct" => return Err(mismatch()),
            _ => {}
        }
        if matches!(row.role, "spec_proof" | "calls_proof") != row.goals.is_some() {
            return Err(mismatch());
        }
        *goals = goals
            .checked_add(row.goals.unwrap_or(0))
            .ok_or_else(mismatch)?;
    }
    if targets
        .values()
        .all(|(theorem, spec, correct, count)| *spec && *correct && *count == theorem.conditions)
    {
        Ok(())
    } else {
        Err(mismatch())
    }
}

pub(crate) fn show(inspection: &Inspection) {
    for row in &inspection.declarations {
        println!("{} {} ({}, {})", row.kind, row.name, row.target, row.role);
        println!("  type {:?}", row.ty);
        if let Some(value) = &row.value {
            println!("  value {value:?}");
        }
        println!("  dependencies {:?}", row.dependencies);
        if row.kind == "theorem" {
            println!("  axioms {:?}", row.axioms);
        }
        if let Some(goals) = row.goals {
            println!("  goals {goals}");
        }
    }
}
