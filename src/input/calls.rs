//! Call sites are recorded in Rust evaluation order, with a separate edge
//! for every occurrence. A function still contributes only one theorem.
use super::simple_name;
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    ops::Range,
};
use syn::{Expr, FnArg, ItemFn, Pat, Stmt, spanned::Spanned, visit::Visit};

/// A resolved call in a scalar function body. Byte ranges in a public
/// [call graph](crate::CallGraph) refer to the original UTF-8 source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallSite {
    /// Unqualified same-file function name.
    pub callee: String,
    /// Entire call, including the argument list.
    pub range: Range<usize>,
    /// Each actual argument in order, including repeated arguments.
    pub arguments: Vec<Range<usize>>,
    /// Parameter indices for a whole-body call forwarding only parameters.
    /// Other expressions are checked by relating the entire computation.
    pub forwarding: Option<Vec<usize>>,
}

// Keep offsets relative to the function while comparing whole-file,
// single-item and original source parses.
pub(crate) type DirectCalls = BTreeMap<String, Vec<CallSite>>;

#[derive(Default)]
struct Calls<'a>(Vec<&'a syn::ExprCall>);

impl<'a> Visit<'a> for Calls<'a> {
    fn visit_expr_call(&mut self, call: &'a syn::ExprCall) {
        syn::visit::visit_expr_call(self, call);
        self.0.push(call);
    }
}

pub(crate) fn sites(f: &ItemFn) -> Result<Vec<CallSite>, String> {
    let mut calls = Calls::default();
    calls.visit_block(&f.block);
    let start = f.span().byte_range().start;
    let relative = |span: proc_macro2::Span| {
        let range = span.byte_range();
        range.start - start..range.end - start
    };
    let tail =
        matches!(f.block.stmts.as_slice(), [Stmt::Expr(Expr::Call(_), None)]) && calls.0.len() == 1;
    calls
        .0
        .into_iter()
        .map(|call| {
            let callee = simple_name(&call.func)
                .ok_or("only direct, unqualified calls to same-file functions are supported")?;
            let forwarding = if tail {
                call.args
                    .iter()
                    .map(|arg| {
                        let id = simple_name(arg)?;
                        f.sig.inputs.iter().position(|p| {
                            matches!(p,
                    FnArg::Typed(p) if matches!(&*p.pat, Pat::Ident(i) if i.ident == *id))
                        })
                    })
                    .collect()
            } else {
                None
            };
            Ok(CallSite {
                callee: callee.to_string(),
                range: relative(call.span()),
                arguments: call.args.iter().map(|a| relative(a.span())).collect(),
                forwarding,
            })
        })
        .collect()
}

/// Start with leaves. Decrement once per occurrence, including repeated
/// edges. A cycle, missing leaf or anything depending on it cannot enter
/// the result. Use a worklist even for a chain of thousands of small items.
pub(crate) fn order<'a>(names: impl Iterator<Item = &'a str>, calls: &DirectCalls) -> Vec<&'a str> {
    let mut ready = Vec::new();
    let mut unique = HashSet::new();
    let mut remaining = HashMap::new();
    let mut users = HashMap::<&str, Vec<&str>>::new();
    for name in names {
        // A duplicate definition must never decrement the same edge twice.
        // Selection reports duplicate names as blockers independently.
        if !unique.insert(name) {
            continue;
        }
        if let Some(sites) = calls.get(name) {
            remaining.insert(name, sites.len());
            for site in sites {
                users.entry(&site.callee).or_default().push(name);
            }
        } else {
            ready.push(name);
        }
    }
    let mut i = 0;
    while i < ready.len() {
        if let Some(callers) = users.get(ready[i]) {
            for &caller in callers {
                let count = remaining.get_mut(caller).unwrap();
                *count -= 1;
                if *count == 0 {
                    ready.push(caller);
                }
            }
        }
        i += 1;
    }
    ready
}

pub(crate) fn reachable<'a>(root: &'a str, calls: &'a DirectCalls) -> HashSet<&'a str> {
    let mut visited = HashSet::from([root]);
    let mut pending = vec![root];
    while let Some(caller) = pending.pop() {
        for site in calls.get(caller).into_iter().flatten() {
            if visited.insert(&site.callee) {
                pending.push(&site.callee);
            }
        }
    }
    visited
}
