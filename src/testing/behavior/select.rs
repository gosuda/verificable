//! Match declarations by qualified name, including explicit concrete calls.
//! Seeing the same spelling is insufficient when an alias or the shape of a
//! generated object has changed.
use super::{
    super::{
        Class,
        analyze::{self, File, Function, Piece, Plan},
        mentions::{self, Import, Mentions},
        names,
        program::{self, Group},
    },
    Report, Status, Target, choices,
};
use crate::Error;
use proc_macro2::TokenStream;
use std::{
    collections::{BTreeMap, BTreeSet},
    ops::Range,
};
use syn::{
    Item,
    ext::IdentExt,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(super) struct Work<'a> {
    pub old: Group<'a>,
    pub new: Group<'a>,
    pub rows: Vec<Row>,
}

pub(super) struct Row {
    pub target: usize,
    // None means a local or nested static cannot be read by the checker.
    pub globals: [Option<Vec<String>>; 2],
}

impl Row {
    pub fn isolated(&self) -> bool {
        self.globals
            .iter()
            .any(|globals| globals.as_ref().is_none_or(|g| !g.is_empty()))
    }
}

type Index<'a> = BTreeMap<&'a str, Vec<&'a Function>>;

fn index<'a>(file: &'a File, selector: Option<&str>) -> Index<'a> {
    let mut index = Index::new();
    for f in &file.functions {
        if selector.is_none_or(|name| name == f.name) {
            index.entry(&f.name).or_default().push(f);
        }
    }
    if selector.is_some() {
        for entries in index.values_mut() {
            if entries.iter().any(|f| f.callable) {
                entries.retain(|f| f.callable);
            }
        }
    }
    index
}

#[derive(Default)]
struct Paths(Vec<Vec<String>>);

impl<'ast> Visit<'ast> for Paths {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        self.0.push(
            path.segments
                .iter()
                .map(|s| s.ident.unraw().to_string())
                .collect(),
        );
        visit::visit_path(self, path);
    }
}

struct Definition {
    text: String,
    range: Range<usize>,
    paths: Paths,
}

#[derive(Default)]
struct Types {
    declarations: BTreeMap<String, Definition>,
    modules: BTreeSet<String>,
    imports: BTreeMap<String, Vec<Import>>,
}

impl Types {
    fn read(file: &File) -> Result<Self, Error> {
        let mut types = Self::default();
        types.collect(file, "", &syn::parse_file(&file.text)?.items)?;
        Ok(types)
    }

    // Index declarations, not whole modules. Changing a helper body in m
    // must not make a function returning m::R look incompatible.
    fn collect(&mut self, file: &File, scope: &str, items: &[Item]) -> Result<(), Error> {
        for item in items {
            let span = item.span().byte_range();
            let range = span.start + file.offset..span.end + file.offset;
            let name = match item {
                Item::Mod(m) => {
                    if let Some((_, items)) = &m.content {
                        let key = format!("{scope}{}", m.ident.unraw());
                        self.modules.insert(key.clone());
                        self.collect(file, &format!("{key}::"), items)?;
                    }
                    continue;
                }
                Item::Use(u) => {
                    let imports = self.imports.entry(scope.to_owned()).or_default();
                    let first = imports.len();
                    mentions::imports(&u.tree, &[], imports);
                    for import in &imports[first..] {
                        if let Some(name) = &import.name {
                            self.declarations.insert(
                                format!("{scope}{name}"),
                                Definition {
                                    range: range.clone(),
                                    text: import.declaration(),
                                    paths: Paths::default(),
                                },
                            );
                        }
                    }
                    continue;
                }
                Item::Struct(s) => &s.ident,
                Item::Enum(e) => &e.ident,
                Item::Type(t) => &t.ident,
                Item::Union(u) => &u.ident,
                Item::Const(c) => &c.ident,
                _ => continue,
            };
            let text: TokenStream = file.text[span]
                .parse()
                .map_err(|_| Error::Input(format!("cannot read the declaration of {name}")))?;
            let mut paths = Paths::default();
            paths.visit_item(item);
            self.declarations.insert(
                format!("{scope}{}", name.unraw()),
                Definition {
                    range,
                    text: text.to_string(),
                    paths,
                },
            );
        }
        Ok(())
    }

    // Keep each path in the scope that declares it. In particular an R at
    // the root cannot supply m::R. Follow aliases of modules and re-exports.
    fn referenced(&self, paths: Paths) -> Result<BTreeMap<String, &str>, String> {
        let mut pending: Vec<_> = paths.0.into_iter().map(|p| (String::new(), p, 0)).collect();
        let mut seen = BTreeSet::new();
        let mut used = BTreeMap::new();
        while let Some((scope, path, depth)) = pending.pop() {
            let Some((head, tail)) = path.split_first() else {
                continue;
            };
            if !seen.insert((scope.clone(), path.clone())) {
                continue;
            }
            if depth > 64 {
                return Err("cannot follow the type's imports".into());
            }
            let key = format!("{scope}{head}");
            if head == "self" {
                pending.push((scope, tail.to_vec(), depth));
                continue;
            }
            if self.modules.contains(&key) {
                pending.push((format!("{key}::"), tail.to_vec(), depth));
                continue;
            }
            if let Some(definition) = self.declarations.get(&key)
                && used.insert(key.clone(), definition.text.as_str()).is_none()
            {
                for path in &definition.paths.0 {
                    pending.push((scope.clone(), path.clone(), 0));
                }
            }
            let Some(imports) = self.imports.get(&scope) else {
                continue;
            };
            for import in imports {
                match &import.name {
                    Some(name) if name == head => {
                        let next = [import.path.as_slice(), tail].concat();
                        pending.push((scope.clone(), next, depth + 1));
                    }
                    None if !self.declarations.contains_key(&key) => {
                        let module = import.path.join("::");
                        let module = format!("{scope}{}", module.trim_start_matches("self::"));
                        if self.modules.contains(&module) {
                            pending.push((format!("{module}::"), path.clone(), depth + 1));
                        }
                    }
                    _ => {}
                }
            }
        }
        Ok(used)
    }

    fn signature(
        &self,
        file: &File,
        f: &Function,
    ) -> Result<(String, BTreeMap<String, &str>), String> {
        let range = f.range.start - file.offset..f.range.end - file.offset;
        let item = &file.text[range];
        let decl = syn::parse_str::<syn::ImplItemFn>(item)
            .map_err(|_| "cannot locate the original signature")?;
        let mut span = decl.sig.span().byte_range();
        if !matches!(decl.vis, syn::Visibility::Inherited) {
            span.start = decl.vis.span().byte_range().start;
        }
        let sig: TokenStream = item[span].parse().map_err(|_| "cannot read signature")?;
        let mut paths = Paths::default();
        paths.visit_signature(&decl.sig);
        if let Some((owner, _)) = f.name.split_once("::") {
            paths
                .0
                .push(vec![owner.trim_start_matches("r#").to_owned()]);
        }
        Ok((sig.to_string(), self.referenced(paths)?))
    }
}

// Inspect only the code selected for this target. In particular a static
// inside another method or a glob import by itself need not rule it out.
fn globals(file: &File, plan: &Plan) -> Result<Option<Vec<String>>, String> {
    let mut code = Mentions::new(plan.contracts.requires.clone().unwrap_or_default());
    let mut accessible = Vec::new();
    for (&i, wanted) in &plan.kept {
        if matches!(file.parts[i].first(), Some(Piece::Import(_))) {
            for &j in wanted {
                if let Piece::Import(text) = &file.parts[i][j] {
                    let tokens = text
                        .parse()
                        .map_err(|_| "cannot inspect the selected import")?;
                    code.imports.extend(Mentions::new(tokens).imports);
                }
            }
            continue;
        }
        let range = &file.items[i];
        let mut bytes = file.text.as_bytes()[range.clone()].to_vec();
        for (j, part) in file.parts[i].iter().enumerate() {
            if let Piece::Method(method) = part
                && !wanted.contains(&j)
            {
                analyze::blank(
                    &mut bytes,
                    method.start - range.start..method.end - range.start,
                );
            }
        }
        let text = std::str::from_utf8(&bytes).map_err(|_| "invalid source range")?;
        let part = Mentions::new(
            text.parse()
                .map_err(|_| "cannot inspect the selected code")?,
        );
        if !part.statics.is_empty()
            && let Ok(item) = syn::parse_str::<syn::ItemStatic>(text)
            && !file.types.constant(&item.ty)
        {
            accessible.push(item.ident.to_string());
        }
        code.join(&part);
    }

    check_reflection(file, &code)?;
    let mutable = code
        .statics
        .iter()
        .filter(|(_, ty)| ty.as_ref().is_none_or(|ty| !file.types.constant(ty)))
        .count();
    Ok((accessible.len() == mutable).then_some(accessible))
}

// The ordinary name check covers qualified paths. A glob can introduce
// either function unqualified, including behind another local rename.
fn check_reflection(file: &File, code: &Mentions) -> Result<(), String> {
    let inner = names::targets(&code.imports);
    for glob in code.imports.iter().filter(|i| i.name.is_none()) {
        let origins = names::resolve(&glob.path, &file.types.imports, &inner)?;
        if !origins.iter().any(|path| path == &["std", "any"]) {
            continue;
        }
        let reflects = |name: &str| matches!(name, "type_name" | "type_name_of_val");
        for name in &code.names {
            let alias = inner.contains_key(name) || file.types.imports.contains_key(name);
            if reflects(name)
                || alias
                    && names::resolve(std::slice::from_ref(name), &file.types.imports, &inner)?
                        .iter()
                        .any(|p| p.last().is_some_and(|n| reflects(n)))
            {
                return Err("type reflection can reveal the generated module name".into());
            }
        }
        break;
    }
    Ok(())
}

fn plan<'a>(f: &'a Function, side: &str) -> Result<&'a Plan, String> {
    let p = program::check(f).map_err(|e| format!("{side}: {e}"))?;
    if p.overlap.is_some() || p.classes.contains(&Class::Async) || p.uses_tokio {
        return Err(format!(
            "{side}: async functions and Tokio require separate tests"
        ));
    }
    if p.classes.contains(&Class::Unsafe) {
        return Err(format!(
            "{side}: unsafe code requires a separate Miri check"
        ));
    }
    Ok(p)
}

pub(super) fn pairs<'a>(
    old: &'a File,
    new: &'a File,
    selector: Option<&str>,
    report: &mut Report,
) -> Result<Work<'a>, Error> {
    let (before, after) = (index(old, selector), index(new, selector));
    let (a, b) = (Types::read(old)?, Types::read(new)?);
    let mut work = Work {
        old: vec![],
        new: vec![],
        rows: vec![],
    };
    let mut seen = BTreeSet::new();
    let names = old
        .functions
        .iter()
        .chain(&new.functions)
        .map(|f| f.name.as_str());
    for name in names.filter(|&n| seen.insert(n) && selector.is_none_or(|s| n == s)) {
        let first = before.get(name).map_or(&[][..], Vec::as_slice);
        let second = after.get(name).map_or(&[][..], Vec::as_slice);
        let range = |items: &[&Function]| match items {
            [f] if f.callable => Some(f.range.clone()),
            _ => None,
        };
        let requires = |items: &[&Function]| match items {
            [f] => f.plan.as_ref().ok().map(|p| p.contracts.requires.is_some()),
            _ => None,
        };
        let mut target = Target {
            name: name.to_owned(),
            baseline: range(first),
            current: range(second),
            baseline_requires: requires(first),
            current_requires: requires(second),
            requires_difference: None,
            status: Status::Incomplete,
            reason: Some("comparison did not run".into()),
            inputs: 0,
            filtered: 0,
            attempts: 0,
            duplicates: 0,
            guided: 0,
            exhaustive: false,
            max_length: None,
            witness: None,
            arguments: vec![],
            changed_types: BTreeMap::new(),
        };
        let mut pair = || {
            let ([left], [right]) = (first, second) else {
                return Err(match (first, second) {
                    ([], _) => "new function or item",
                    (_, []) => "removed function or item",
                    _ => "ambiguous name with multiple declarations",
                }
                .to_owned());
            };
            if left.callable && right.callable {
                let (old_sig, old_refs) = a.signature(old, left)?;
                let (new_sig, new_refs) = b.signature(new, right)?;
                for (key, text) in &old_refs {
                    if new_refs.get(key).is_some_and(|next| next != text) {
                        target.changed_types.insert(
                            key.clone(),
                            [
                                a.declarations[key].range.clone(),
                                b.declarations[key].range.clone(),
                            ],
                        );
                    }
                }
                if old_sig != new_sig || old_refs != new_refs {
                    return Err("signature or referenced type changed".into());
                }
            }
            let p = plan(left, "old")?;
            let q = plan(right, "new")?;
            let state = [globals(old, p)?, globals(new, q)?];
            Ok((*left, p, *right, q, state))
        };
        match pair() {
            Ok((left, p, right, q, globals)) => {
                target.arguments = p.params.iter().map(|p| p.name.clone()).collect();
                target.max_length = p
                    .params
                    .iter()
                    .any(|p| old.types.grows(&p.storage))
                    .then_some(choices::MAX_LENGTH);
                let index = work.rows.len();
                work.rows.push(Row {
                    target: report.targets.len(),
                    globals,
                });
                work.old.push((index, left, p));
                work.new.push((index, right, q));
            }
            Err(reason) => target.stop(Status::Skipped, reason),
        }
        report.targets.push(target);
    }
    if report.targets.is_empty() {
        return Err(Error::Input(selector.map_or_else(
            || "no functions to compare".into(),
            |name| format!("no function named {name}"),
        )));
    }
    Ok(work)
}
