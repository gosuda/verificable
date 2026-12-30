//! Never borrow the contract of a function that merely shares a name.
//! Resolve ordinary declarations and imports, refusing ambiguous paths.
use super::{Context, scalar};
use crate::generalize::project::{Module, Target};
use syn::{Ident, Item, ItemFn, Path, UseTree};

fn name(id: &Ident) -> String {
    id.to_string().trim_start_matches("r#").to_owned()
}

struct Import {
    parts: Vec<String>,
    absolute: bool,
    glob: bool,
    conditional: bool,
}

fn imports(tree: &UseTree, prefix: &mut Vec<String>, first: &str, out: &mut Vec<Import>) {
    let mut add = |id: Option<&Ident>| {
        let mut parts = prefix.clone();
        match id {
            Some(id) if id != "self" => parts.push(name(id)),
            None => parts.push(first.to_owned()),
            _ => {}
        }
        out.push(Import {
            parts,
            absolute: false,
            glob: id.is_none(),
            conditional: false,
        });
    };
    match tree {
        UseTree::Name(n)
            if name(&n.ident) == first
                || n.ident == "self" && prefix.last().is_some_and(|p| p == first) =>
        {
            add(Some(&n.ident))
        }
        UseTree::Rename(r) if name(&r.rename) == first => add(Some(&r.ident)),
        UseTree::Group(group) => {
            for child in &group.items {
                imports(child, prefix, first, out);
            }
        }
        UseTree::Path(p) => {
            prefix.push(name(&p.ident));
            imports(&p.tree, prefix, first, out);
            prefix.pop();
        }
        UseTree::Glob(_) => add(None),
        _ => {}
    }
}

#[derive(Clone, Copy)]
struct Scope<'a> {
    target: &'a Target,
    module: &'a Module,
}

impl<'a> Scope<'a> {
    fn find(target: &'a Target, path: &str) -> Option<Self> {
        let mut modules = target.modules.iter().filter(|m| m.name == path);
        let module = modules.next()?;
        (module.hold.is_none() && modules.next().is_none()).then_some(Self { target, module })
    }

    fn renamed_extern(self, id: &str) -> bool {
        self.module.items.iter().any(|item| {
            matches!(item, Item::ExternCrate(e)
                if e.rename.as_ref().is_some_and(|(_, alias)| name(alias) == id))
        })
    }

    fn declarations(self, first: &str, value: bool) -> Option<(Option<&'a Item>, Vec<Import>)> {
        let mut declaration = None;
        let mut matches = Vec::new();
        for item in &self.module.items {
            let id = match item {
                Item::Use(u) => {
                    let offset = matches.len();
                    imports(&u.tree, &mut Vec::new(), first, &mut matches);
                    for import in &mut matches[offset..] {
                        import.absolute = u.leading_colon.is_some();
                        import.conditional = !u.attrs.is_empty();
                    }
                    continue;
                }
                Item::ExternCrate(e) if !value => {
                    let alias = e.rename.as_ref().map_or(&e.ident, |(_, id)| id);
                    if name(alias) == first {
                        matches.push(Import {
                            parts: vec![name(&e.ident)],
                            absolute: true,
                            glob: false,
                            conditional: !e.attrs.is_empty(),
                        });
                    }
                    continue;
                }
                Item::Fn(f) if value => &f.sig.ident,
                Item::Const(c) if value => &c.ident,
                Item::Static(s) if value => &s.ident,
                Item::Mod(m) if !value => &m.ident,
                Item::Type(t) if !value => &t.ident,
                Item::Enum(e) if !value => &e.ident,
                Item::Union(u) if !value => &u.ident,
                Item::Trait(t) if !value => &t.ident,
                Item::TraitAlias(t) if !value => &t.ident,
                Item::Struct(s) => &s.ident,
                _ => continue,
            };
            if name(id) == first && declaration.replace(item).is_some() {
                return None;
            }
        }
        // A relative glob does not define its own prefix. An absolute
        // `use ::shop::*` can bring in a local name `shop`, however.
        matches.retain(|m| !m.glob || m.absolute || m.parts.first().is_none_or(|p| p != first));
        if declaration.is_some() || matches.iter().any(|m| !m.glob) {
            matches.retain(|m| !m.glob);
        }
        Some((declaration, matches))
    }
}

enum Base {
    Lexical,
    Qualified,
    External,
}

#[derive(Clone, Copy)]
enum Query {
    Function,
    Unshadowed,
}

enum Found<'a> {
    Function(&'a ItemFn, Scope<'a>),
    Unshadowed,
}

impl<'a> Context<'a> {
    fn scope(&self) -> Scope<'a> {
        Scope {
            target: self.target,
            module: self.module,
        }
    }

    // Follow known globs by the same rules as calls. An unresolved import
    // might replace a standard type or one of its constructors.
    pub(super) fn unshadowed(&self, id: &str) -> bool {
        self.clear_in(self.scope(), id)
    }

    fn clear_in(&self, scope: Scope<'a>, id: &str) -> bool {
        matches!(
            self.lookup(scope, &[id.to_owned()], Base::Lexical, Query::Unshadowed, 0),
            Some(Found::Unshadowed)
        )
    }

    pub(super) fn standard_crate(&self, id: &str, absolute: bool) -> bool {
        (if absolute {
            self.target.extern_prelude
        } else {
            self.unshadowed(id)
        }) && Scope::find(self.target, "").is_some_and(|root| !root.renamed_extern(id))
    }

    pub(super) fn shadowed_macro(&self, id: &Ident) -> bool {
        let first = name(id);
        self.target.modules.iter().any(|module| {
            if !module.name.is_empty()
                && module.name != self.module.name
                && !self.module.name.starts_with(&format!("{}::", module.name))
            {
                return false;
            }
            module.items.iter().any(|item| match item {
                Item::Macro(m) => m.ident.as_ref().is_some_and(|i| name(i) == first),
                Item::Use(u) => {
                    let mut matches = Vec::new();
                    imports(&u.tree, &mut Vec::new(), &first, &mut matches);
                    matches.iter().any(|m| !m.glob)
                }
                _ => false,
            })
        })
    }

    pub(super) fn resolve(&self, path: &Path) -> Option<(&'a ItemFn, &'a str)> {
        self.definition(path).map(|(f, owner)| (f, owner.code()))
    }

    // Name lookup inside a callee must use its defining module and Cargo target.
    pub(super) fn definition(&self, path: &Path) -> Option<(&'a ItemFn, Self)> {
        if path.segments.iter().any(|s| !s.arguments.is_empty()) {
            return None;
        }
        let parts: Vec<_> = path.segments.iter().map(|s| name(&s.ident)).collect();
        let base = if path.leading_colon.is_some() {
            Base::External
        } else {
            Base::Lexical
        };
        let Found::Function(f, scope) =
            self.lookup(self.scope(), &parts, base, Query::Function, 0)?
        else {
            return None;
        };
        // A type alias can change the domain even when its spelling is
        // an integer primitive such as u8. Check the defining module too.
        if !std::ptr::eq(self.module, scope.module)
            && scalar::PRIMITIVES
                .iter()
                .any(|ty| !self.clear_in(scope, ty))
        {
            return None;
        }
        Some((
            f,
            Self {
                target: scope.target,
                module: scope.module,
                ..*self
            },
        ))
    }

    fn lookup(
        &self,
        scope: Scope<'a>,
        parts: &[String],
        base: Base,
        query: Query,
        depth: usize,
    ) -> Option<Found<'a>> {
        // Bound even cyclic aliases. Only a fresh, unqualified path can
        // fall back to the extern prelude (Rust 2018 and later).
        if depth > 32 || parts.len() > 64 {
            return None;
        }
        // A library linked into another target is compiled without cfg(test).
        // Its unit-only modules may even hide a different glob re-export.
        if scope.module.test_only && !std::ptr::eq(scope.target, self.target) {
            return None;
        }
        let (first, rest) = parts.split_first()?;
        let descend = |target, path: &str| {
            self.lookup(
                Scope::find(target, path)?,
                rest,
                Base::Qualified,
                query,
                depth + 1,
            )
        };
        let external = || {
            if !scope.target.extern_prelude || scope.target.kind == "lib" {
                return None;
            }
            let root = Scope::find(scope.target, "")?;
            if root.renamed_extern(first) {
                return None;
            }
            let library = self
                .package
                .targets
                .iter()
                .find(|t| t.kind == "lib" && t.name == *first)?;
            descend(library, "")
        };
        if matches!(base, Base::External) {
            return external();
        }
        match first.as_str() {
            "crate" => return descend(scope.target, ""),
            "self" => return descend(scope.target, &scope.module.name),
            "super" if !scope.module.name.is_empty() => {
                let parent = scope.module.name.rsplit_once("::").map_or("", |(p, _)| p);
                return descend(scope.target, parent);
            }
            _ => {}
        }
        let checking = rest.is_empty() && matches!(query, Query::Unshadowed);
        let value = rest.is_empty()
            && (!checking || matches!(first.as_str(), "Ok" | "Err" | "Some" | "None"));
        let (declared, imports) = scope.declarations(first, value)?;
        if checking {
            if declared.is_some() || imports.iter().any(|i| !i.glob) {
                return None;
            }
            if imports.is_empty() {
                return Some(Found::Unshadowed);
            }
        }
        match (declared, imports.as_slice()) {
            (Some(Item::Fn(f)), []) => Some(Found::Function(f, scope)),
            (Some(Item::Mod(m)), []) => {
                descend(scope.target, &scope.module.qualify(&m.ident.to_string()))
            }
            (None, [import])
                if !import.conditional
                    && (scope.target.extern_prelude
                        || !import.absolute
                            && matches!(
                                import.parts.first().map(String::as_str),
                                Some("super" | "self" | "crate")
                            )) =>
            {
                let mut expanded = import.parts.clone();
                expanded.extend_from_slice(rest);
                let base = if import.absolute {
                    Base::External
                } else {
                    Base::Lexical
                };
                self.lookup(scope, &expanded, base, query, depth + 1)
            }
            (None, []) if matches!(base, Base::Lexical) => external(),
            // Never use the external contract if a local declaration,
            // conditional import, unsupported alias or ambiguity shadowed it.
            _ => None,
        }
    }
}
