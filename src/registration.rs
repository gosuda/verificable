//! Compare the original declarations recorded by generated Cargo tests.
use crate::Scan;
use proc_macro2::{TokenStream, TokenTree};
use std::collections::HashMap;
use syn::{ImplItem, ImplItemFn, Item, Meta, Type, spanned::Spanned};

impl Scan {
    /// Describe changes to the registered (target name, original header) pairs.
    /// Pass the same UTF-8 source used by [scan](crate::scan). The pinned text
    /// includes attributes and the opening body brace. Even formatting changes
    /// require review. Diagnostics omit the source and make no semantic claims.
    /// Use [Self::validate_pinned_scope] as well to check selection and blockers.
    pub fn registered_header_changes(&self, source: &str, headers: &[(&str, &str)]) -> Vec<String> {
        // This public API may receive text other than the source we scanned.
        // Never parse it for diagnostics when it exceeds the input limits.
        if let Err(error) = crate::guard::source(source) {
            return vec![format!("cannot compare registered headers: {error}")];
        }
        let mut fallback = None;
        let mut changes = Vec::new();
        for &(name, header) in headers {
            let current = self
                .targets
                .iter()
                .find(|t| t.name == name)
                .and_then(|t| source.get(t.start..t.end))
                .or_else(|| {
                    fallback
                        .get_or_insert_with(|| declarations(source))
                        .get(name)
                        .copied()
                });
            if header.ends_with('{') && current.is_some_and(|s| s.starts_with(header)) {
                continue;
            }
            // Only the exact prefix above can pass. Token comparison labels
            // the warning and never authorizes a changed declaration.
            let before = contracts(&format!("{header}}}"));
            let after = current.map(contracts).unwrap_or_default();
            let what = match (before[0] != after[0], before[1] != after[1]) {
                (true, true) => "requires and ensures",
                (true, false) => "requires",
                (false, true) => "ensures",
                (false, false) => "header/signature",
            };
            changes.push(format!("{name}: {what} changed"));
        }
        changes
    }
}

// Removing only ensures can exclude the function altogether. Recover its
// actual clauses for diagnostics, without treating it as an eligible target.
fn declarations(source: &str) -> HashMap<String, &str> {
    let mut items = HashMap::new();
    let Ok(file) = syn::parse_file(source) else {
        return items;
    };
    // syn discards these prefixes before computing token offsets.
    let code = source.strip_prefix('\u{feff}').unwrap_or(source);
    let code = &code[file.shebang.as_ref().map_or(0, String::len)..];
    for item in &file.items {
        if let Item::Fn(f) = item {
            if let Some(text) = code.get(f.span().byte_range()) {
                items.insert(f.sig.ident.to_string(), text);
            }
        } else if let Item::Impl(block) = item
            && block.trait_.is_none()
            && let Type::Path(ty) = &*block.self_ty
            && let Some(owner) = ty.path.get_ident()
        {
            for member in &block.items {
                if let ImplItem::Fn(f) = member
                    && let Some(text) = code.get(f.span().byte_range())
                {
                    items.insert(format!("{owner}::{}", f.sig.ident), text);
                }
            }
        }
    }
    items
}

fn contracts(item: &str) -> [Vec<String>; 2] {
    let mut clauses = [Vec::new(), Vec::new()];
    if crate::guard::source(item).is_err() {
        return clauses;
    }
    if let Ok(f) = syn::parse_str::<ImplItemFn>(item) {
        for attr in f.attrs {
            let Meta::List(list) = attr.meta else {
                continue;
            };
            let path = &list.path.segments;
            if path.len() == 2 && path[0].ident == "hax_lib" {
                match path[1].ident.to_string().as_str() {
                    "requires" => clauses[0].push(tokens(list.tokens)),
                    "ensures" => clauses[1].push(tokens(list.tokens)),
                    _ => {}
                }
            }
        }
    }
    clauses
}

// Ignore comments and spacing, including spacing between punctuation tokens.
fn tokens(stream: TokenStream) -> String {
    stream
        .into_iter()
        .map(|token| match token {
            TokenTree::Group(g) => format!("{:?}({})", g.delimiter(), tokens(g.stream())),
            other => other.to_string(),
        })
        .collect::<Vec<_>>()
        .join(" ")
}
