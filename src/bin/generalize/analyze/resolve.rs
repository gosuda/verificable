//! Restrict cross-file matching to the Cargo library and unambiguous module
//! paths. A last-segment match could attach another function's contract.
use super::Context;
use crate::generalize::project::Target;
use syn::{Item, ItemFn, Path, UseTree};

fn imports(tree: &UseTree, prefix: &mut Vec<String>, first: &str, paths: &mut Vec<Vec<String>>) {
    let mut add = |name: &syn::Ident| {
        let mut path = prefix.clone();
        if name != "self" {
            path.push(name.to_string());
        }
        paths.push(path);
    };
    match tree {
        UseTree::Name(n) if n.ident == first => add(&n.ident),
        UseTree::Rename(r) if r.rename == first => add(&r.ident),
        UseTree::Group(g) => {
            for child in &g.items {
                imports(child, prefix, first, paths);
            }
        }
        UseTree::Path(p) => {
            prefix.push(p.ident.to_string());
            imports(&p.tree, prefix, first, paths);
            prefix.pop();
        }
        UseTree::Glob(_) => {
            let mut path = prefix.clone();
            path.push(first.to_owned());
            paths.push(path);
        }
        _ => {}
    }
}

impl<'a> Context<'a> {
    pub(super) fn resolve(&self, path: &Path) -> Option<(&'a ItemFn, &'a str)> {
        if path.segments.iter().any(|s| !s.arguments.is_empty()) {
            return None;
        }
        let parts: Vec<_> = path.segments.iter().map(|s| s.ident.to_string()).collect();
        let first = parts.first()?;
        let mut paths = Vec::new();
        if path.leading_colon.is_none() && !matches!(first.as_str(), "super" | "crate" | "self") {
            for item in &self.module.items {
                if let Item::Use(u) = item
                    && u.attrs.is_empty()
                {
                    imports(&u.tree, &mut Vec::new(), first, &mut paths);
                }
            }
        }
        paths.push(vec![first.clone()]);
        let mut candidates = Vec::new();
        for mut prefix in paths {
            prefix.extend_from_slice(&parts[1..]);
            let Some((target, module, name)) = self.locate(&prefix) else {
                continue;
            };
            for scope in target.modules.iter().filter(|m| m.name == module) {
                for item in &scope.items {
                    if let Item::Fn(f) = item
                        && f.sig.ident == name
                    {
                        if scope.hold.is_some() && target.selected {
                            return None;
                        }
                        let code = self.project.files[&scope.path].code();
                        candidates.push((f, code));
                    }
                }
            }
        }
        match candidates.as_slice() {
            [one] => Some(*one),
            _ => None,
        }
    }

    fn locate<'b>(&self, path: &'b [String]) -> Option<(&'a Target, String, &'b str)> {
        let (name, mut dirs) = path.split_last()?;
        let mut target = self.target;
        let mut base = self.module.name.as_str();
        if let Some(first) = dirs.first() {
            match first.as_str() {
                "crate" => {
                    base = "";
                    dirs = &dirs[1..];
                }
                "self" => dirs = &dirs[1..],
                "super" => {
                    while dirs.first().is_some_and(|s| s == "super") {
                        if base.is_empty() {
                            return None;
                        }
                        base = base.rsplit_once("::").map_or("", |(s, _)| s);
                        dirs = &dirs[1..];
                    }
                }
                _ => {
                    if let Some(lib) =
                        self.package.targets.iter().find(|t| {
                            t.kind == "lib" && t.name == *first && self.target.kind != "lib"
                        })
                    {
                        target = lib;
                        base = "";
                        dirs = &dirs[1..];
                    }
                }
            }
        }
        let module = std::iter::once(base)
            .filter(|b| !b.is_empty())
            .chain(dirs.iter().map(String::as_str))
            .collect::<Vec<_>>()
            .join("::");
        Some((target, module, name))
    }
}
