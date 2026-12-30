//! Rust expands item macros before resolving names. Without expansion even
//! a path like shop::refund might refer to a generated local module.
use std::{collections::BTreeSet, path::Path};
use syn::{Attribute, Ident, Item, Meta, Token, UseTree, punctuated::Punctuated, spanned::Spanned};

const BUILTINS: &[&str] = &[
    "Clone",
    "Copy",
    "Debug",
    "Default",
    "Eq",
    "Hash",
    "Ord",
    "PartialEq",
    "PartialOrd",
];

// An import anywhere in the module may shadow a derive macro, or even the
// derive attribute itself. Carry possible bindings into child modules.
#[derive(Clone, Default)]
pub(super) struct Bindings {
    names: BTreeSet<String>,
    glob: bool,
}

impl Bindings {
    fn bind(&mut self, id: &Ident) {
        let name = id.to_string();
        let name = name.trim_start_matches("r#");
        if name == "derive" || BUILTINS.contains(&name) {
            self.names.insert(name.to_owned());
        }
    }

    fn import(&mut self, tree: &UseTree, parent: Option<&Ident>) {
        match tree {
            UseTree::Glob(_) => self.glob = true,
            UseTree::Name(n) if n.ident == "self" => {
                if let Some(name) = parent {
                    self.bind(name);
                }
            }
            UseTree::Name(n) => self.bind(&n.ident),
            UseTree::Rename(r) => self.bind(&r.rename),
            UseTree::Path(p) => self.import(&p.tree, Some(&p.ident)),
            UseTree::Group(group) => {
                for child in &group.items {
                    self.import(child, parent);
                }
            }
        }
    }

    pub(super) fn extend(&mut self, items: &[Item]) {
        for item in items {
            match item {
                Item::Use(u) => self.import(&u.tree, None),
                Item::Macro(syn::ItemMacro {
                    ident: Some(id), ..
                }) => self.bind(id),
                Item::ExternCrate(e) => self.bind(e.rename.as_ref().map_or(&e.ident, |(_, id)| id)),
                _ => {}
            }
        }
    }

    fn builtin_derive(&self, attr: &Attribute) -> bool {
        if !attr.path().is_ident("derive") || self.glob || self.names.contains("derive") {
            return false;
        }
        attr.parse_args_with(Punctuated::<Ident, Token![,]>::parse_terminated)
            .is_ok_and(|names| {
                !names.is_empty()
                    && names.iter().all(|id| {
                        let name = id.to_string();
                        BUILTINS.contains(&name.as_str()) && !self.names.contains(&name)
                    })
            })
    }
}

pub(super) struct Site {
    label: String,
    line: usize,
}

impl Site {
    pub(super) fn at(self, path: &Path) -> String {
        format!("{} at {}:{}", self.label, path.display(), self.line)
    }
}

pub(super) fn attribute(attr: &Attribute) -> Site {
    let name = attr
        .path()
        .segments
        .iter()
        .map(|s| s.ident.to_string())
        .collect::<Vec<_>>()
        .join("::");
    Site {
        label: format!("attribute {name}"),
        line: attr.path().span().start().line,
    }
}

// Documentation and lint settings do not affect module loading or bindings.
pub(super) fn inert(path: &syn::Path) -> bool {
    path.get_ident().is_some_and(|id| {
        matches!(
            id.to_string().as_str(),
            "doc" | "allow" | "warn" | "deny" | "forbid" | "expect"
        )
    }) || (path.leading_colon.is_none()
        && path.segments.len() == 2
        && path.segments[0].ident == "rustfmt"
        && path.segments[1].ident == "skip")
}

fn transparent(meta: &Meta) -> bool {
    let path = meta.path();
    if inert(path) {
        return true;
    }
    if path.is_ident("cfg_attr") {
        return meta
            .require_list()
            .and_then(|list| list.parse_args_with(Punctuated::<Meta, Token![,]>::parse_terminated))
            .is_ok_and(|args| args.iter().skip(1).all(transparent));
    }
    if path.segments.len() == 2 {
        let ns = &path.segments[0].ident;
        let attr = path.segments[1].ident.to_string();
        return ns == "hax_lib" && matches!(attr.as_str(), "requires" | "ensures" | "attributes");
    }
    path.get_ident().is_some_and(|id| {
        matches!(
            id.to_string().as_str(),
            "cfg"
                | "path"
                | "test"
                | "ignore"
                | "should_panic"
                | "inline"
                | "cold"
                | "must_use"
                | "deprecated"
                | "track_caller"
                | "repr"
                | "non_exhaustive"
                | "macro_export"
        )
    })
}

pub(super) fn opaque(items: &[Item], bindings: Option<&Bindings>) -> Option<Site> {
    for item in items {
        let attrs = match item {
            Item::Macro(m) if super::is_include(m) && super::inactive(&m.attrs) => continue,
            Item::Macro(m) if m.mac.path.is_ident("macro_rules") && m.ident.is_some() => &m.attrs,
            Item::Macro(m) => {
                let name = &m.mac.path.segments.last()?.ident;
                return Some(Site {
                    label: format!("item macro {name}!"),
                    line: name.span().start().line,
                });
            }
            Item::Const(i) => &i.attrs,
            Item::Enum(i) => &i.attrs,
            Item::ExternCrate(i) => &i.attrs,
            Item::Fn(i) => &i.attrs,
            Item::Impl(i) => &i.attrs,
            Item::Mod(i) => &i.attrs,
            Item::Static(i) => &i.attrs,
            Item::Struct(i) => &i.attrs,
            Item::Trait(i) => &i.attrs,
            Item::TraitAlias(i) => &i.attrs,
            Item::Type(i) => &i.attrs,
            Item::Union(i) => &i.attrs,
            Item::Use(i) => &i.attrs,
            _ => {
                return Some(Site {
                    label: "unsupported item".into(),
                    line: item.span().start().line,
                });
            }
        };
        let data = matches!(item, Item::Struct(_) | Item::Enum(_) | Item::Union(_));
        for attr in attrs {
            if transparent(&attr.meta) || data && bindings.is_some_and(|b| b.builtin_derive(attr)) {
                continue;
            }
            return Some(attribute(attr));
        }
    }
    None
}
