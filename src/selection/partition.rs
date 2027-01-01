//! Partition only after validating the entire file and any registration.
//! Each connected component gets the ordinary extraction and correspondence
//! checks. A caller and all of its helpers stay in the same Lean project.
use super::{CallGraph, Edition, Error, Report, Selection, Verifier, select_group};
use std::{
    collections::{HashMap, HashSet},
    time::Instant,
};

fn components(graph: &CallGraph) -> Option<Vec<HashSet<&str>>> {
    if graph.root.is_some()
        || graph.targets.len() < 2
        || graph
            .targets
            .iter()
            .any(|t| t.method.is_some() || !t.types.is_empty())
    {
        return None;
    }
    let mut neighbors: HashMap<&str, Vec<&str>> = HashMap::new();
    for (caller, sites) in &graph.calls {
        for site in sites {
            neighbors.entry(caller).or_default().push(&site.callee);
            neighbors.entry(&site.callee).or_default().push(caller);
        }
    }
    let mut seen = HashSet::new();
    let mut result = Vec::new();
    for item in &graph.targets {
        let root = item.name.as_str();
        if seen.contains(root) {
            continue;
        }
        // Bound the extra parsing work for generated files.
        if result.len() == 32 {
            return None;
        }
        let mut group = HashSet::new();
        let mut pending = vec![root];
        while let Some(node) = pending.pop() {
            if seen.insert(node) {
                group.insert(node);
                if let Some(next) = neighbors.get(node) {
                    pending.extend(next);
                }
            }
        }
        result.push(group);
    }
    (result.len() > 1 && seen.len() == graph.targets.len()).then_some(result)
}

pub(super) fn split<'a>(source: &'a str, graph: &CallGraph) -> Option<Vec<Selection<'a>>> {
    components(graph)?
        .into_iter()
        .map(|names| {
            let expected = graph
                .targets
                .iter()
                .filter(|t| names.contains(t.name.as_str()))
                .collect::<Vec<_>>();
            let expected_calls = graph
                .calls
                .iter()
                .filter(|(name, _)| names.contains(name.as_str()))
                .count();
            let part = select_group(source, None, Some(names)).ok()?;
            let sub = &part.graph;
            sub.validate().ok()?;
            if !sub.targets.iter().eq(expected)
                || sub.calls.len() != expected_calls
                || sub
                    .calls
                    .iter()
                    .any(|(name, sites)| graph.calls.get(name) != Some(sites))
            {
                return None;
            }
            Some(part)
        })
        .collect()
}

pub(super) fn verify(
    verifier: &Verifier,
    start: Instant,
    original: &str,
    graph: &CallGraph,
    parts: Vec<Selection<'_>>,
    edition: Edition,
) -> Result<Report, Error> {
    let mismatch = || Error::Evidence("inconsistent proof component selection".into());
    let mode = graph.targets.first().ok_or_else(mismatch)?.mode;
    let mut results = HashMap::new();
    let mut rungs = Vec::new();
    for part in parts {
        let report = verifier.run(start, original, &part.input, Some(&part.graph), edition)?;
        if report.mode != mode || report.theorems.len() != part.graph.targets.len() {
            return Err(mismatch());
        }
        for (t, proof) in part.graph.targets.iter().zip(report.theorems) {
            if proof.name != format!("subject.{}.spec.proof", t.extracted)
                || results.insert(t.name.clone(), proof).is_some()
            {
                return Err(mismatch());
            }
        }
        rungs.extend(report.rungs);
    }
    let theorems = graph
        .targets
        .iter()
        .map(|t| results.remove(&t.name).ok_or_else(mismatch))
        .collect::<Result<_, _>>()?;
    if !results.is_empty() {
        return Err(mismatch());
    }
    Ok(Report {
        mode,
        theorems,
        rungs,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::selection::select;

    #[test]
    fn separated_targets_retain_source_positions_and_all_shared_callees() {
        let file = "pub fn a(n:u8)->u8{b(n)}\npub fn other(n:u8)->u8{n}\npub fn b(n:u8)->u8{n}\npub fn c(n:u8)->u8{a(b(n))}";
        let graph = select(file, None).unwrap().graph;
        let parts = split(file, &graph).unwrap();
        assert_eq!(parts.len(), 2);
        assert_eq!(
            parts[0].graph.targets,
            [0, 2, 3].map(|i| graph.targets[i].clone())
        );
        assert_eq!(parts[0].graph.calls, graph.calls);
        assert_eq!(parts[1].graph.targets, [graph.targets[1].clone()]);
        assert!(split(file, &select(file, Some("a")).unwrap().graph).is_none());
    }
}
