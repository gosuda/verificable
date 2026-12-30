//! Resolve only direct standard paths and explicit imports in this module.
//! An unknown binding must never fall back to a similarly named prelude item.
use std::collections::{BTreeMap, BTreeSet};
use syn::{Generics, Ident, Item, Path, ReturnType, Signature, Type, UseTree, ext::IdentExt};
use unicode_normalization::UnicodeNormalization;

pub(super) fn ident(name: &Ident) -> String {
    name.unraw().to_string().nfc().collect()
}

#[derive(Default)]
pub(super) struct Names {
    // None represents a local, conditional or multiply bound name.
    bindings: BTreeMap<String, Option<String>>,
    result_aliases: BTreeSet<String>,
    unknown: bool,
}

impl Names {
    pub(super) fn collect(items: &[Item]) -> Self {
        let mut names = Self::default();
        for item in items {
            let binding = match item {
                Item::Use(u) => {
                    let prefix = if u.leading_colon.is_some() { "::" } else { "" };
                    names.import(prefix, &u.tree, super::attribute_hold(&u.attrs).is_none());
                    continue;
                }
                Item::ExternCrate(c) => c.rename.as_ref().map_or(&c.ident, |(_, n)| n),
                Item::Mod(m) => &m.ident,
                Item::Struct(s) => &s.ident,
                Item::Enum(e) => &e.ident,
                Item::Union(u) => &u.ident,
                Item::Type(t) => {
                    if let Type::Path(p) = &*t.ty
                        && p.path
                            .segments
                            .last()
                            .is_some_and(|s| ident(&s.ident) == "Result")
                    {
                        names.result_aliases.insert(ident(&t.ident));
                    }
                    &t.ident
                }
                Item::Trait(t) => &t.ident,
                Item::TraitAlias(t) => &t.ident,
                Item::Macro(m) if m.ident.is_none() => {
                    names.unknown = true;
                    continue;
                }
                Item::Verbatim(_) => {
                    names.unknown = true;
                    continue;
                }
                _ => continue,
            };
            names.bindings.insert(ident(binding), None);
        }
        names
    }

    fn import(&mut self, prefix: &str, tree: &UseTree, unconditional: bool) {
        let (from, alias) = match tree {
            UseTree::Path(p) => {
                let next = format!("{prefix}{}::", ident(&p.ident));
                return self.import(&next, &p.tree, unconditional);
            }
            UseTree::Group(group) => {
                for item in &group.items {
                    self.import(prefix, item, unconditional);
                }
                return;
            }
            UseTree::Glob(_) => {
                self.unknown = true;
                return;
            }
            UseTree::Rename(r) => (ident(&r.ident), Some(ident(&r.rename))),
            UseTree::Name(n) => (ident(&n.ident), None),
        };
        let path = if from == "self" {
            prefix.trim_end_matches("::").to_owned()
        } else {
            format!("{prefix}{from}")
        };
        let name = alias.unwrap_or_else(|| path.rsplit("::").next().unwrap_or("").to_owned());
        if path.ends_with("::Result") {
            self.result_aliases.insert(name.clone());
        }
        self.bindings
            .entry(name)
            .and_modify(|target| *target = None)
            .or_insert(unconditional.then_some(path));
    }

    pub(super) fn candidate(&self, sig: &Signature) -> bool {
        if ident(&sig.ident) == "write" {
            return true;
        }
        let ReturnType::Type(_, ty) = &sig.output else {
            return false;
        };
        let Type::Path(p) = &**ty else { return false };
        p.path.segments.last().is_some_and(|last| {
            let name = ident(&last.ident);
            name == "Result"
                || self.result_aliases.contains(&name)
                || (name.ends_with("Result") && !last.arguments.is_none())
        })
    }

    pub(super) fn shadows(&self, generics: &Generics) -> bool {
        generics.type_params().any(|param| {
            let name = ident(&param.ident);
            matches!(
                name.as_str(),
                "std" | "core" | "io" | "Result" | "String" | "Write" | "u8" | "usize" | "str"
            ) || self.bindings.contains_key(&name)
        })
    }

    pub(super) fn resolve(&self, path: &Path) -> Option<String> {
        let mut parts = path.segments.iter();
        let mut first = ident(&parts.next()?.ident);
        if path.leading_colon.is_some() {
            if !matches!(first.as_str(), "std" | "core") {
                return None;
            }
        } else if let Some(target) = self.bindings.get(&first) {
            let target = target.as_ref()?;
            // A relative import such as `use std::io` may itself be shadowed.
            if !target.starts_with("::")
                && (self.unknown || self.bindings.contains_key(target.split("::").next()?))
            {
                return None;
            }
            let target = target.trim_start_matches("::");
            if !target.starts_with("std::") && !target.starts_with("core::") {
                return None;
            }
            first = target.to_owned();
        } else if self.unknown {
            return None;
        }
        for part in parts {
            first.push_str("::");
            first.push_str(&ident(&part.ident));
        }
        Some(first)
    }
}
