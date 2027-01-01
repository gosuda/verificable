//! Match declarations by qualified name, including explicit concrete calls.
//! Seeing the same spelling is insufficient when an alias or the shape of a
//! generated object has changed.
use super::{
    super::{
        Class,
        analyze::{File, Function, Plan},
        mentions::Mentions,
        program::{self, Group},
    },
    Report, Status, Target, choices,
};
use crate::Error;
use proc_macro2::TokenStream;
use std::collections::{BTreeMap, BTreeSet};
use syn::{Item, spanned::Spanned};

pub(super) struct Work<'a> {
    pub old: Group<'a>,
    pub new: Group<'a>,
    pub rows: Vec<usize>,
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

struct Types(BTreeMap<String, String>);

impl Types {
    fn read(file: &File) -> Result<Self, Error> {
        let mut types = BTreeMap::new();
        for item in syn::parse_file(&file.text)?.items {
            let name = match &item {
                Item::Struct(s) => &s.ident,
                Item::Enum(e) => &e.ident,
                Item::Type(t) => &t.ident,
                Item::Union(u) => &u.ident,
                Item::Const(c) => &c.ident,
                _ => continue,
            };
            let item = &file.text[item.span().byte_range()];
            let tokens: TokenStream = item
                .parse()
                .map_err(|_| Error::Input(format!("cannot read the declaration of {name}")))?;
            types.insert(name.to_string(), tokens.to_string());
        }
        for (name, meanings) in &file.types.imports {
            let paths: Vec<_> = meanings.iter().map(|path| path.join("::")).collect();
            types.insert(name.clone(), paths.join(", "));
        }
        Ok(Self(types))
    }

    fn signature(
        &self,
        file: &File,
        f: &Function,
    ) -> Result<(String, BTreeMap<String, String>), String> {
        let range = f.range.start - file.offset..f.range.end - file.offset;
        let item = &file.text[range];
        let decl = syn::parse_str::<syn::ImplItemFn>(item)
            .map_err(|_| "cannot locate the original signature")?;
        let mut span = decl.sig.span().byte_range();
        if !matches!(decl.vis, syn::Visibility::Inherited) {
            span.start = decl.vis.span().byte_range().start;
        }
        let sig: TokenStream = item[span].parse().map_err(|_| "cannot read signature")?;
        let mut names = Mentions::new(sig.clone()).names;
        if let Some((owner, _)) = f.name.split_once("::") {
            names.insert(owner.to_owned());
        }
        let mut seen = BTreeMap::new();
        let mut pending = Vec::from_iter(names);
        while let Some(name) = pending.pop() {
            if let Some(text) = self.0.get(&name)
                && seen.insert(name, text.clone()).is_none()
            {
                let tokens = text.parse().map_err(|_| "cannot read a referenced type")?;
                pending.extend(Mentions::new(tokens).names);
            }
        }
        Ok((sig.to_string(), seen))
    }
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
        };
        let pair = || {
            let ([left], [right]) = (first, second) else {
                return Err(match (first, second) {
                    ([], _) => "new function or item",
                    (_, []) => "removed function or item",
                    _ => "ambiguous name with multiple declarations",
                }
                .to_owned());
            };
            if left.callable
                && right.callable
                && a.signature(old, left)? != b.signature(new, right)?
            {
                return Err("signature or referenced type changed".into());
            }
            Ok((*left, plan(left, "old")?, *right, plan(right, "new")?))
        };
        match pair() {
            Ok((left, p, right, q)) => {
                target.arguments = p.params.iter().map(|p| p.name.clone()).collect();
                target.max_length = p
                    .params
                    .iter()
                    .any(|p| old.types.grows(&p.storage))
                    .then_some(choices::MAX_LENGTH);
                let index = work.rows.len();
                work.rows.push(report.targets.len());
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
