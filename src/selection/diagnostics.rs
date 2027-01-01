use super::{CallGraph, Error, select_source};
use crate::{
    Precondition,
    preconditions::diagnostics::{Panic, explain},
};
use serde_json::{Value, json};
use std::{collections::HashMap, fmt::Display};
use syn::{ImplItem, Item, ext::IdentExt, spanned::Spanned};

// Keep source-dependent details separate from the public Scan, Selected and
// Precondition layouts and from inventories used as verification evidence.
pub struct ScanDiagnostics {
    graph: CallGraph,
    panics: Vec<(usize, Panic)>,
}

impl CallGraph {
    /// Scan the original file for the CLI. Only explain selected targets for
    /// which the final inventory still reports a concrete panic.
    #[doc(hidden)]
    pub fn scan_diagnostics(
        source: &str,
        function: Option<&str>,
    ) -> Result<ScanDiagnostics, Error> {
        let (selection, file, offset) = select_source(source, function, None)?;
        let graph = selection.graph;
        let mut panics = Vec::new();
        let targets: HashMap<_, _> = graph
            .targets
            .iter()
            .enumerate()
            .filter_map(|(index, t)| {
                let Precondition::Panics { inputs, .. } = &t.precondition else {
                    return None;
                };
                Some((t.start, (index, t, inputs)))
            })
            .collect();
        if !targets.is_empty() {
            let owners: HashMap<_, _> = file
                .items
                .iter()
                .filter_map(|item| {
                    let Item::Struct(s) = item else { return None };
                    Some((s.ident.unraw().to_string(), s))
                })
                .collect();
            let mut record =
                |span: proc_macro2::Span, attrs: &[syn::Attribute], sig: &syn::Signature| {
                    let range = span.byte_range();
                    let Some(&(i, t, inputs)) = targets.get(&(range.start + offset)) else {
                        return;
                    };
                    let owner = t.types.last().and_then(|name| owners.get(name)).copied();
                    if range.end + offset == t.end
                        && let Some(panic) = explain(attrs, sig, owner, inputs, source, offset)
                    {
                        panics.push((i, panic));
                    }
                };
            for item in &file.items {
                match item {
                    Item::Fn(f) => record(f.span(), &f.attrs, &f.sig),
                    Item::Impl(block) => {
                        for item in &block.items {
                            if let ImplItem::Fn(f) = item {
                                record(f.span(), &f.attrs, &f.sig);
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(ScanDiagnostics { graph, panics })
    }
}

impl ScanDiagnostics {
    pub fn graph(&self) -> &CallGraph {
        &self.graph
    }

    pub fn json(&self) -> Value {
        let mut report = self.graph.json();
        for (index, panic) in &self.panics {
            report["targets"][*index]["precondition"]["panic"] = json!(panic);
        }
        report
    }

    pub fn panics(&self) -> impl Iterator<Item = (&str, impl Display)> {
        self.panics
            .iter()
            .map(|(i, panic)| (self.graph.targets[*i].name.as_str(), panic))
    }
}
