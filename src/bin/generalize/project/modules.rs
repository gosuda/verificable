//! Count every possible owner before suppressing duplicate test reports.
use super::{Source, Target, is_test, names, qualify};
use std::{
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    path::PathBuf,
};
use syn::{Expr, Item, ItemMod, Lit, Meta};

// Only an ordinary out-of-line declaration with one feature gate. In
// particular, a path, cfg_attr or second cfg may change which file is loaded.
fn feature(module: &ItemMod) -> Option<(String, bool)> {
    if module.content.is_some() || module.unsafety.is_some() {
        return None;
    }
    let mut attrs = module.attrs.iter().filter(|a| !names::inert(a.path()));
    let gate = attrs.next()?;
    if !gate.path().is_ident("cfg") || attrs.next().is_some() {
        return None;
    }
    let (condition, negated) = match gate.parse_args::<Meta>().ok()? {
        Meta::List(list) if list.path.is_ident("not") => (list.parse_args().ok()?, true),
        condition => (condition, false),
    };
    if let Meta::NameValue(value) = condition
        && value.path.is_ident("feature")
        && let Expr::Lit(literal) = value.value
        && literal.attrs.is_empty()
        && let Lit::Str(name) = literal.lit
        && name.suffix().is_empty()
    {
        return Some((name.value(), negated));
    }
    None
}

// Both cfg choices resolve relative to the same directory and load exactly
// one file. Keep one declaration for name resolution as well as traversal.
pub(super) fn fold_complements(items: &mut Vec<Item>) {
    let mut declarations = BTreeMap::<_, Vec<_>>::new();
    // A macro_rules! between declarations changes the child's textual scope.
    let mut macros = 0;
    for item in items.iter() {
        if matches!(item, Item::Macro(_)) {
            macros += 1;
        } else if let Item::Mod(module) = item {
            let ident = module.ident.to_string();
            declarations
                .entry(ident.trim_start_matches("r#").to_owned())
                .or_default()
                .push((module, macros));
        }
    }
    let pairs: BTreeSet<_> = declarations
        .into_values()
        .filter_map(|modules| {
            let [(a, before), (b, after)] = modules[..] else {
                return None;
            };
            if before != after || a.ident != b.ident {
                return None;
            }
            let (x, left) = feature(a)?;
            let (y, right) = feature(b)?;
            (x == y && left != right).then(|| a.ident.to_string())
        })
        .collect();
    if pairs.is_empty() {
        return;
    }
    let mut loaded = BTreeSet::new();
    items.retain_mut(|item| {
        let Item::Mod(module) = item else { return true };
        let name = module.ident.to_string();
        if !pairs.contains(&name) {
            return true;
        }
        module.attrs.retain(|attr| !attr.path().is_ident("cfg"));
        loaded.insert(name)
    });
}

// Keep the module scopes separate: ambiguous paths must still fail lookup.
// Each load has already contributed its children, includes and sharing flag.
pub(super) fn deduplicate(target: &mut Target, files: &BTreeMap<PathBuf, Source>) {
    let mut exclusions = BTreeSet::new();
    target
        .exclusions
        .retain(|reason| exclusions.insert(reason.clone()));
    let mut seen = BTreeMap::new();
    for index in 0..target.modules.len() {
        let (previous, rest) = target.modules.split_at_mut(index);
        let module = &mut rest[0];
        let shared = files[&module.path].shared;
        module.items.retain(|item| {
            let Item::Fn(test) = item else { return true };
            if !is_test(&test.attrs) {
                return true;
            }
            let id = &test.sig.ident;
            let start = id.span().start();
            let key = (
                module.path.clone(),
                qualify(&module.name, &id.to_string()),
                start.line,
            );
            match seen.entry(key) {
                Entry::Vacant(entry) => {
                    entry.insert((index, BTreeSet::from([start.column])));
                    true
                }
                Entry::Occupied(mut entry) => {
                    let (first, columns) = entry.get_mut();
                    // Separate inline declarations can share a line without
                    // loading a file twice. No edit is safe in that case.
                    if !shared {
                        module.hold.get_or_insert_with(|| {
                            "ambiguous test declarations on the same line".into()
                        });
                    }
                    if let Some(kept) = previous.get_mut(*first) {
                        kept.test_only |= module.test_only;
                        if kept.hold.is_none() {
                            kept.hold = module.hold.clone();
                        }
                    }
                    // Only a second load of the same token is redundant.
                    columns.insert(start.column)
                }
            }
        });
    }
}
