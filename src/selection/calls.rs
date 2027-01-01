//! Resolve direct calls within a closed file of free functions. Check local
//! syntax and types first, then retain only the dependency-closed DAG.
use super::{Candidate, Context, Scan, free, select};
pub use crate::input::calls::CallSite;
use crate::{
    Error, Mode,
    correspondence::Signatures,
    input::{self, DirectCalls, calls},
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, HashSet},
    ops::{Deref, Range},
};
use syn::{Item, spanned::Spanned};

fn standalone(file: &syn::File) -> bool {
    file.items.iter().all(|item| match item {
        Item::Fn(f) => f.attrs.iter().all(|a| {
            let path = a.path();
            path.is_ident("doc")
                || path.segments.len() == 2
                    && path.segments[0].ident == "hax_lib"
                    && matches!(
                        path.segments[1].ident.to_string().as_str(),
                        "ensures" | "requires"
                    )
        }),
        _ => input::test_module(item),
    })
}

pub(super) fn resolve<'a>(
    source: &'a str,
    file: &syn::File,
    ctx: &Context,
    items: &mut [Candidate<'a>],
) -> DirectCalls {
    let mut edges = DirectCalls::new();
    let supported = ctx.blockers.is_empty() && standalone(file);
    let mut signatures = None;
    // Only free functions can participate. Each has exactly one candidate,
    // even when other items (e.g. impls) contribute several.
    let functions = file.items.iter().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    });
    for (f, candidate) in functions.zip(items.iter_mut().filter(|item| item.kind == "function")) {
        if candidate.input.is_ok() {
            if !supported && input::minmax::uses(f) {
                candidate.input = Err("integer min and max require standalone free functions without imports, traits or ambiguous names".into());
            }
            continue;
        }
        let sites = match calls::sites(f) {
            Ok(sites) if sites.is_empty() => continue,
            Ok(sites) => sites,
            Err(reason) => {
                candidate.input = Err(reason);
                continue;
            }
        };
        candidate.input = (|| {
            if !supported {
                return Err("same-file calls require standalone free functions without imports, modules or ambiguous names".into());
            }
            let text = source
                .get(candidate.span.clone())
                .ok_or("invalid caller source span")?;
            let input = free(text, f, ctx, Some(sites))?;
            signatures
                .get_or_insert_with(|| Signatures::read(file))
                .check(f)?;
            edges.extend(input.direct_calls.clone());
            Ok(input)
        })();
    }
    if edges.is_empty() {
        return edges;
    }

    let names = items.iter().filter_map(|item| {
        let input = item.input.as_ref().ok()?;
        input.targets[0]
            .scalar_loop
            .is_none()
            .then_some(item.name.as_str())
    });
    let closed: HashSet<_> = calls::order(names, &edges)
        .into_iter()
        .map(str::to_owned)
        .collect();
    for item in items {
        if let Some(sites) = edges.get(&item.name)
            && let Some(site) = sites.iter().find(|s| !closed.contains(&s.callee))
        {
            item.input = Err(format!(
                "{} depends on an unsupported helper or recursion without a termination proof through {}",
                item.name, site.callee
            ));
        }
    }
    edges.retain(|caller, _| closed.contains(caller));
    edges
}

/// Original UTF-8 byte ranges of the complete attributes, including `#[...]`.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct CallContract {
    /// An explicit precondition, when present.
    pub requires: Option<Range<usize>>,
    /// The explicit postcondition, before any normalization.
    pub ensures: Range<usize>,
}

/// A scan with all resolved same-file calls, including occurrences nested
/// inside expressions. This is a syntactic plan, never a proof.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallGraph {
    /// Definitions, contracts, exclusions and blockers for this selection.
    pub scan: Scan,
    /// Explicitly requested root, if any.
    pub root: Option<String>,
    /// Sites by caller. Each argument is visited before the containing call.
    pub calls: BTreeMap<String, Vec<CallSite>>,
    /// In a graph with calls, every selected explicit contract by name.
    /// Automatic panic-freedom checks have no original contract attributes.
    pub contracts: BTreeMap<String, CallContract>,
}

impl Deref for CallGraph {
    type Target = Scan;
    fn deref(&self) -> &Scan {
        &self.scan
    }
}

impl CallGraph {
    pub(super) fn new(
        scan: Scan,
        function: Option<&str>,
        mut calls: DirectCalls,
        file: &syn::File,
        offset: usize,
    ) -> Result<Self, Error> {
        let mut contracts = BTreeMap::new();
        if !calls.is_empty() {
            let selected: BTreeMap<_, _> = scan
                .targets
                .iter()
                .filter(|t| t.mode == Mode::Contracts)
                .map(|t| (t.name.as_str(), t.requires))
                .collect();
            for item in &file.items {
                let Item::Fn(f) = item else { continue };
                let name = f.sig.ident.to_string();
                let Some(&conditional) = selected.get(name.as_str()) else {
                    continue;
                };
                let attribute = |label: &str| {
                    f.attrs.iter().find_map(|a| {
                        let path = a.path();
                        (path.segments.len() == 2
                            && path.segments[0].ident == "hax_lib"
                            && path.segments[1].ident == label)
                            .then(|| {
                                let span = a.span().byte_range();
                                span.start + offset..span.end + offset
                            })
                    })
                };
                let requires = attribute("requires");
                let Some(ensures) =
                    attribute("ensures").filter(|_| requires.is_some() == conditional)
                else {
                    return Err(Error::Evidence(format!(
                        "inconsistent contract inventory for {name}"
                    )));
                };
                contracts.insert(name, CallContract { requires, ensures });
            }
            if contracts.len() != selected.len() {
                return Err(Error::Evidence("incomplete call contract inventory".into()));
            }
        }
        for target in &scan.targets {
            for site in calls.get_mut(&target.name).into_iter().flatten() {
                for range in std::iter::once(&mut site.range).chain(&mut site.arguments) {
                    range.start += target.start;
                    range.end += target.start;
                }
            }
        }
        Ok(Self {
            scan,
            root: function.map(str::to_owned),
            calls,
            contracts,
        })
    }

    /// The scan inventory, including each call argument's byte range without
    /// the source text or its comments. The CLI can also show panicking
    /// expressions while it still has the original syntax tree.
    pub fn json(&self) -> Value {
        let mut report = self.scan.json();
        if !self.calls.is_empty() {
            let mut calls = Vec::new();
            for target in &self.targets {
                for site in self.calls.get(&target.name).into_iter().flatten() {
                    calls.push(json!({
                        "caller": target.name, "callee": site.callee,
                        "start": site.range.start, "end": site.range.end,
                        "arguments": site.arguments, "forwarding": site.forwarding,
                        "requires": self.contracts.get(&site.callee).is_some_and(|c| c.requires.is_some()),
                    }));
                }
            }
            report["root"] = json!(self.root);
            report["calls"] = Value::Array(calls);
            report["contracts"] = json!(self.contracts);
        }
        report
    }
}

/// Inventory a file or the full transitive dependencies of a selected root.
/// Like [scan](crate::scan), this never runs Rust or Lean.
///
/// Calls must name standalone free functions directly. Inputs and results
/// are by-value `bool`, `u8`, `u16`, `u32` or `u64`. Calls may be nested in
/// scalar body expressions. Imports, qualified paths, recursion, calls in
/// contracts and calls involving loop or reference functions are excluded.
///
/// A standalone leaf may instead use integer `x.min(y)` and `x.max(y)`.
/// Its parameters and result must all have one type, `u8`, `u16`, `u32`,
/// `u64` or `i8`. Operands can use parameters, integer literals, parentheses,
/// checked `+`, `-`, `*`, `/`, `%` and nested min or max calls. A receiver
/// must have a known type before method lookup. An immutable `let` without
/// a type annotation is allowed if its initializer determines the type.
/// Unsuffixed literals can take their type from the receiver. The leaf
/// cannot call a free function.
/// Signed bytes support unconditional checks only. Contracts still use
/// the ordinary scalar grammar. Imports, traits and custom types exclude
/// these methods even when selecting a single function.
///
/// Check [`Scan::blockers`] before using the plan.
///
/// ```
/// let source = "fn cap(n:u8)->u8{n.min(10)} fn price(n:u8)->u8{cap(n)} fn quote(n:u8)->u8{price(n)}";
/// let graph = verificable::scan_with_calls(source, Some("quote"))?;
/// assert!(graph.blockers.is_empty());
/// assert_eq!(graph.targets.len(), 3);
/// assert_eq!(graph.calls["quote"][0].callee, "price");
/// assert_eq!(&source[graph.calls["price"][0].range.clone()], "cap(n)");
/// # Ok::<_, verificable::Error>(())
/// ```
pub fn scan_with_calls(source: &str, function: Option<&str>) -> Result<CallGraph, Error> {
    Ok(select(source, function)?.graph)
}

#[cfg(test)]
mod tests {
    use crate::selection::select;

    #[test]
    fn records_argument_positions_for_each_edge_and_checks_the_source_again() {
        let src = "fn fit(x:u8,y:u8)->u8{choose(y,x)}
                   fn choose(a:u8,b:u8)->u8{if a == 0 { b } else { a }}
                   fn same(x:u8)->u8{choose(x,x)}";
        let selection = select(src, None).unwrap();
        assert!(selection.graph.blockers.is_empty());
        let edges = selection.input.direct_calls;
        assert_eq!(edges.len(), 2);
        assert_eq!(edges["fit"][0].callee, "choose");
        assert_eq!(edges["fit"][0].forwarding, Some(vec![1, 0]));
        assert_eq!(edges["same"][0].forwarding, Some(vec![0, 0]));
        assert!(crate::input::parse_with_calls("fn other(x:u8)->u8{x}", edges.clone()).is_err());
        assert!(
            crate::input::parse_with_calls(&src.replace("choose(y,x)", "choose(x,y)"), edges)
                .is_err()
        );
        assert!(
            select(src, Some("choose"))
                .unwrap()
                .input
                .direct_calls
                .is_empty()
        );
    }
}
