//! Insert a site number before the first argument and a guard before the
//! first statement of each helper. Rust still evaluates all arguments in
//! their original order, including nested calls and short-circuited paths.
use super::CallObservation;
use crate::{
    Error, Precondition,
    testing::{
        Class,
        analyze::{File, Function},
        contract,
        types::Pass,
    },
};
use std::collections::{BTreeMap, BTreeSet};

pub(in crate::testing) struct Plan {
    pub(super) sites: Vec<CallObservation>,
    /// The generated module is relative to the source without its BOM.
    starts: BTreeSet<usize>,
    insertions: BTreeMap<usize, String>,
}

impl Plan {
    pub(super) fn new(source: &str, file: &File, root: &Function) -> Result<Self, String> {
        let graph = &file.scan;
        if let Some(reason) = &root.outside_proof {
            let mut message = format!(
                "expected resolved acyclic calls between same-file scalar free functions. {reason}"
            );
            if let Some(detail) = graph.blockers.iter().find(|b| !b.contains(reason)) {
                message.push_str(". ");
                message.push_str(detail);
            }
            return Err(message);
        }
        let functions: BTreeMap<_, _> = file
            .functions
            .iter()
            .filter(|f| f.callable)
            .map(|f| (f.range.start, f))
            .collect();
        let mut starts = BTreeSet::new();
        let mut insertions = BTreeMap::new();
        let mut sites = Vec::new();
        for target in &graph.targets {
            let name = &target.name;
            let f = functions
                .get(&target.start)
                .filter(|f| f.name == *name && f.range.end == target.end)
                .ok_or_else(|| format!("ambiguous definition of {name}"))?;
            let plan = f.plan.as_ref().map_err(|why| format!("{name}: {why}"))?;
            if plan.owner.is_some()
                || plan.classes != [Class::Other]
                || plan.overlap.is_some()
                || plan.params.iter().any(|p| p.pass != Pass::Value)
            {
                return Err(format!(
                    "{name} must be a by-value scalar free function without loops"
                ));
            }
            // Impossible predicates and known arithmetic faults block a proof
            // but can be observed at runtime. Never guess an unknown clause.
            if let Precondition::Unknown(reason) = &target.precondition {
                return Err(format!("{name} has an unsupported precondition: {reason}"));
            }
            // Resolution already requires an unambiguous enclosing context
            // for every edge. A leaf has no edges and could otherwise lose a
            // shadowing declaration when the test program drops other items.
            if graph.calls.is_empty()
                && !graph.blockers.is_empty()
                && !matches!(
                    target.precondition,
                    Precondition::Impossible(_) | Precondition::Panics { .. }
                )
            {
                return Err(graph.blockers.join(". "));
            }
            if plan.contracts.requires.is_some() != target.requires {
                return Err(format!("inconsistent precondition for {name}"));
            }
            let start = target.start - file.offset;
            starts.insert(start);
            for call in graph.calls.get(name).into_iter().flatten() {
                let first = call.arguments.first().ok_or("expected a scalar argument")?;
                insertions.insert(first.start - file.offset, format!("{}usize, ", sites.len()));
                sites.push(CallObservation {
                    caller: name.clone(),
                    callee: call.callee.clone(),
                    range: call.range.clone(),
                    requires: graph
                        .contracts
                        .get(&call.callee)
                        .and_then(|c| c.requires.clone()),
                    visits: 0,
                });
            }
            if name == &root.name {
                continue;
            }

            // The supported source names start with a lowercase ASCII letter,
            // so this extra parameter cannot shadow a binding in the source.
            let item = syn::parse_str::<syn::ItemFn>(&source[f.range.clone()])
                .map_err(|e| format!("invalid source range for {name}: {e}"))?;
            let params = item.sig.paren_token.span.open().byte_range().end;
            let body = item.block.brace_token.span.open().byte_range().end;
            insertions.insert(start + params, "__verificable_site: usize, ".into());
            let mut guard = String::from("crate::rt::calls::visit(__verificable_site); ");
            if let Some(predicate) = &plan.contracts.requires {
                let predicate = contract::rewrite(predicate.clone(), &plan.params, None, false)?;
                let arguments: String = plan
                    .params
                    .iter()
                    .map(|p| format!("({:?}.into(), {}.to_string()), ", p.name, p.name))
                    .collect();
                guard.push_str(super::GUARD_LINTS);
                guard.push_str(&format!(
                    "crate::rt::calls::require(__verificable_site, || -> bool {{ {predicate} }}, || ::std::vec![{arguments}]); "
                ));
            }
            insertions.insert(start + body, guard);
        }
        Ok(Self {
            sites,
            starts,
            insertions,
        })
    }

    pub(in crate::testing) fn keeps(&self, start: usize) -> bool {
        self.starts.contains(&start)
    }

    pub(in crate::testing) fn len(&self) -> usize {
        self.sites.len()
    }

    pub(in crate::testing) fn instrument(&self, text: &str) -> Result<String, Error> {
        let mut out = String::with_capacity(text.len());
        let mut from = 0;
        for (&at, code) in &self.insertions {
            out.push_str(
                text.get(from..at)
                    .ok_or_else(|| Error::Evidence("invalid call site offset".into()))?,
            );
            out.push_str(code);
            from = at;
        }
        out.push_str(&text[from..]);
        Ok(out)
    }
}
