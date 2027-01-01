//! Attribute a failed attempt only from the proof driver's checked declaration
//! list. A call graph alone can explain reachability, never a failed goal.
use serde::Serialize;
use std::{
    collections::{HashMap, HashSet, VecDeque},
    fmt,
    ops::Range,
};
use verificable::{CallGraph, CallSite, Selected};

#[derive(Debug, Serialize)]
pub(crate) struct OpenGoals {
    origin: &'static str,
    obligations: Vec<Obligation>,
}

#[derive(Debug, Serialize)]
struct Obligation {
    target: String,
    declaration: String,
    kind: String,
    range: Range<usize>,
    path: Vec<String>,
    via: Vec<Site>,
    // A single calls.proof can cover several actual sites. These are the
    // possible obligations, never a claim that a particular call was reached.
    precondition_sites: Vec<Site>,
}

#[derive(Debug, Serialize)]
struct Site {
    caller: String,
    callee: String,
    range: Range<usize>,
    requires: Option<Range<usize>>,
}

impl fmt::Display for OpenGoals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "origin={}", self.origin)?;
        for goal in &self.obligations {
            write!(f, " {} path={}", goal.declaration, goal.path.join(" -> "))?;
            for site in &goal.precondition_sites {
                write!(
                    f,
                    " precondition={}@{}..{}",
                    site.callee, site.range.start, site.range.end
                )?;
            }
        }
        Ok(())
    }
}

impl OpenGoals {
    pub(crate) fn unknown() -> Self {
        Self {
            origin: "unknown",
            obligations: Vec::new(),
        }
    }
}

/// For a projected module the offsets are relative to the start of that
/// module. Translate back to the original file, including the UTF-8 BOM.
pub(crate) fn identify(
    graph: &CallGraph,
    confirmed: Option<Vec<(String, String)>>,
    base: usize,
    label: impl Fn(&Selected) -> Option<String>,
) -> Option<OpenGoals> {
    let confirmed = confirmed?;
    if !graph.blockers.is_empty() || confirmed.is_empty() {
        return None;
    }
    let mut names = HashMap::new();
    let mut by_extracted = HashMap::new();
    for target in &graph.targets {
        if by_extracted.insert(&target.extracted, target).is_some()
            || names.insert(&target.name, label(target)?).is_some()
        {
            return None;
        }
    }
    let range = |r: Range<usize>| Some(base.checked_add(r.start)?..base.checked_add(r.end)?);
    let site = |caller: &String, s: &CallSite| {
        let pre = graph
            .contracts
            .get(&s.callee)
            .and_then(|c| c.requires.clone());
        Some(Site {
            caller: names.get(caller)?.clone(),
            callee: names.get(&s.callee)?.clone(),
            range: range(s.range.clone())?,
            requires: match pre {
                Some(r) => Some(range(r)?),
                None => None,
            },
        })
    };
    // Traverse once from the requested root. Keep a shortest path to each
    // dependency and all repeated call sites along each edge of that path.
    let mut parent = HashMap::new();
    if let Some(root) = graph.root.as_ref() {
        names.get(root)?;
        let mut queue = VecDeque::from([root]);
        while let Some(node) = queue.pop_front() {
            for call in graph.calls.get(node).into_iter().flatten() {
                names.get(&call.callee)?;
                if &call.callee == root {
                    return None;
                }
                if let std::collections::hash_map::Entry::Vacant(entry) = parent.entry(&call.callee)
                {
                    entry.insert(node);
                    queue.push_back(&call.callee);
                }
            }
        }
    }

    let mut seen = HashSet::new();
    let mut obligations = vec![];
    let mut local = false;
    for (name, kind) in confirmed {
        let target = by_extracted.get(&name)?;
        let declaration = format!("subject.{name}.{kind}.proof");
        if !matches!(kind.as_str(), "spec" | "calls") || !seen.insert(declaration.clone()) {
            return None;
        }
        let mut path = vec![&target.name];
        if let Some(root) = &graph.root {
            while path.last()? != &root {
                path.push(*parent.get(path.last()?)?);
            }
            path.reverse();
        }
        local |= path.len() == 1;
        let mut via = vec![];
        for edge in path.windows(2) {
            for call in graph
                .calls
                .get(edge[0])?
                .iter()
                .filter(|c| &c.callee == edge[1])
            {
                via.push(site(edge[0], call)?);
            }
        }
        let mut precondition_sites = vec![];
        if kind == "calls" {
            for call in graph.calls.get(&target.name)? {
                let located = site(&target.name, call)?;
                if located.requires.is_some() {
                    precondition_sites.push(located);
                }
            }
            if precondition_sites.is_empty() {
                return None;
            }
        }
        obligations.push(Obligation {
            target: names.get(&target.name)?.clone(),
            declaration,
            kind,
            range: range(target.start..target.end)?,
            path: path.into_iter().map(|name| names[name].clone()).collect(),
            via,
            precondition_sites,
        });
    }
    Some(OpenGoals {
        origin: if local { "local" } else { "dependency" },
        obligations,
    })
}

#[cfg(test)]
mod tests;
