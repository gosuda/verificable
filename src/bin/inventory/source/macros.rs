//! A call that looks like a standard macro can resolve to an alias or a
//! macro_rules definition instead. Track possible shadows in active scopes.
use super::Gap;
use crate::inventory::cfg::Cfg;
use proc_macro2::{Delimiter, TokenStream, TokenTree};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    Attribute, Expr, Item, Macro, Token, UseTree, ext::IdentExt, punctuated::Punctuated,
    spanned::Spanned,
};

fn standard(name: &str) -> bool {
    matches!(
        name,
        "assert"
            | "assert_eq"
            | "assert_ne"
            | "cfg"
            | "column"
            | "concat"
            | "dbg"
            | "debug_assert"
            | "debug_assert_eq"
            | "debug_assert_ne"
            | "env"
            | "eprint"
            | "eprintln"
            | "file"
            | "format"
            | "format_args"
            | "include_bytes"
            | "include_str"
            | "line"
            | "matches"
            | "module_path"
            | "option_env"
            | "panic"
            | "print"
            | "println"
            | "stringify"
            | "todo"
            | "unimplemented"
            | "unreachable"
            | "vec"
            | "write"
            | "writeln"
    )
}

#[derive(Clone, Default)]
pub(super) struct Bindings {
    names: BTreeSet<String>,
    glob: bool,
    external: BTreeSet<String>,
}

impl Bindings {
    fn bind(&mut self, id: &syn::Ident) {
        let name = id.unraw().to_string();
        if matches!(name.as_str(), "std" | "core") || standard(&name) {
            self.names.insert(name);
        }
    }

    fn import(&mut self, tree: &UseTree, parent: Option<&syn::Ident>) {
        match tree {
            UseTree::Path(p) => self.import(&p.tree, Some(&p.ident)),
            UseTree::Name(n) if n.ident == "self" => {
                if let Some(id) = parent {
                    self.bind(id);
                }
            }
            UseTree::Name(n) => self.bind(&n.ident),
            UseTree::Rename(r) => self.bind(&r.rename),
            UseTree::Glob(_) => self.glob = true,
            UseTree::Group(g) => g.items.iter().for_each(|t| self.import(t, parent)),
        }
    }

    fn namespace(&mut self, id: &syn::Ident) {
        if matches!(id.unraw().to_string().as_str(), "std" | "core") {
            self.bind(id);
        }
    }

    fn standard_crate(&self, id: &syn::Ident) -> bool {
        let id = id.unraw().to_string();
        matches!(id.as_str(), "std" | "core") && !self.external.contains(&id)
    }

    fn standard(&self, path: &syn::Path) -> bool {
        if self.glob || self.names.contains("std") || self.names.contains("core") {
            return false;
        }
        if let Some(id) = path.get_ident() {
            let name = id.unraw().to_string();
            return standard(&name) && !self.names.contains(&name);
        }
        path.segments.len() == 2
            && self.standard_crate(&path.segments[0].ident)
            && standard(&path.segments[1].ident.unraw().to_string())
    }
}

#[derive(Default)]
pub(super) struct Macros {
    pub(super) scope: Bindings,
    exports: BTreeSet<String>,
    root_calls: BTreeMap<String, String>,
}

impl Macros {
    pub(super) fn new(external: &BTreeSet<String>) -> Self {
        let mut macros = Self::default();
        macros.scope.external.clone_from(external);
        macros
    }

    // Imports apply throughout a scope, while macro_rules uses textual order.
    pub(super) fn enter<'a>(
        &mut self,
        cfg: &mut Cfg,
        items: impl IntoIterator<Item = &'a Item>,
    ) -> Bindings {
        let outer = self.scope.clone();
        for item in items {
            match item {
                Item::Use(u) if !cfg.gate(&u.attrs).excluded => {
                    // Importing std::env also brings the standard env! into scope.
                    if let UseTree::Path(p) = &u.tree
                        && self.scope.standard_crate(&p.ident)
                        && matches!(&*p.tree, UseTree::Name(n) if standard(&n.ident.unraw().to_string()))
                    {
                        continue;
                    }
                    self.scope.import(&u.tree, None);
                }
                Item::Mod(m) if !cfg.gate(&m.attrs).excluded => {
                    self.scope.namespace(&m.ident);
                    self.macro_use(&m.attrs);
                }
                Item::ExternCrate(e) if !cfg.gate(&e.attrs).excluded => {
                    self.scope
                        .namespace(e.rename.as_ref().map_or(&e.ident, |(_, id)| id));
                    self.macro_use(&e.attrs);
                }
                _ => {}
            }
        }
        outer
    }

    pub(super) fn macro_use(&mut self, attrs: &[Attribute]) {
        self.scope.glob |= attrs.iter().any(|a| a.path().is_ident("macro_use"));
    }

    pub(super) fn record_definition(&mut self, item: &syn::ItemMacro) -> bool {
        // An import named `macro_rules` can be invoked as `macro_rules!()`.
        let Some(id) = &item.ident else { return false };
        if !item.mac.path.is_ident("macro_rules") {
            return false;
        }
        self.scope.bind(id);
        if item.attrs.iter().any(|a| a.path().is_ident("macro_export")) {
            self.exports.insert(id.unraw().to_string());
        }
        true
    }

    pub(super) fn arguments(
        &mut self,
        mac: &Macro,
        scope: &str,
        file: &str,
    ) -> Option<Punctuated<Expr, Token![,]>> {
        if !self.scope.standard(&mac.path) {
            return None;
        }
        let name = mac.path.segments.last()?.ident.unraw().to_string();
        let args = if matches!(name.as_str(), "stringify" | "cfg")
            || !block_or_macro(mac.tokens.clone())
        {
            Punctuated::new()
        } else {
            mac.parse_body_with(Punctuated::parse_terminated).ok()?
        };
        // A later child module can export a macro into the crate root.
        if scope.is_empty() && mac.path.get_ident().is_some() {
            self.root_calls
                .entry(name)
                .or_insert_with(|| format!("{file}:{}", mac.span().start().line));
        }
        Some(args)
    }

    pub(super) fn finish(self, gaps: &mut Vec<Gap>) {
        for (name, site) in self.root_calls {
            if self.exports.contains(&name) {
                gaps.push(Gap {
                    name: format!("{name}! at {site}"),
                    reason: "exported macro may shadow a standard macro",
                });
            }
        }
    }
}

// Standard macros have syntax like `vec![0; N]` and `matches!(x, pat if guard)`.
// Without a block or another expansion their arguments can't contain items.
fn block_or_macro(tokens: TokenStream) -> bool {
    tokens.into_iter().any(|token| match token {
        TokenTree::Group(g) => g.delimiter() == Delimiter::Brace || block_or_macro(g.stream()),
        TokenTree::Punct(p) => p.as_char() == '!' && p.spacing() == proc_macro2::Spacing::Alone,
        _ => false,
    })
}
