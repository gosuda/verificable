//! Compare original UTF-8 declarations, never the generated hax wrappers.
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use syn::{ImplItem, Item, Meta, ext::IdentExt, spanned::Spanned};
use verificable::{Mode, Scan, Selected, testing::behavior};

const RANGE: &str = "cannot locate the original declaration";

struct Function<'a> {
    header: &'a str,
    signature: &'a str,
    requires: Option<&'a str>,
    ensures: Option<&'a str>,
    body: &'a str,
    owner: Option<&'a str>,
    mode: Mode,
    types: &'a [String],
}

impl<'a> Function<'a> {
    fn read(
        item: &'a str,
        t: Option<&'a Selected>,
        owner: Option<&'a str>,
    ) -> Result<Self, String> {
        let f = syn::parse_str::<syn::ImplItemFn>(item).map_err(|_| RANGE)?;
        let braces = f.block.brace_token.span;
        let start = braces.open().byte_range().end;
        let end = braces.close().byte_range().start;
        let header = item.get(..start).ok_or(RANGE)?;
        if !header.ends_with('{') || item.get(end..) != Some("}") {
            return Err(RANGE.into());
        }
        let sig = f.sig.span().byte_range();
        let first = match f.vis {
            syn::Visibility::Inherited => sig.start,
            _ => f.vis.span().byte_range().start,
        };
        let mut requires = None;
        let mut ensures = None;
        for attr in f.attrs {
            let Meta::List(list) = attr.meta else {
                continue;
            };
            let path = &list.path.segments;
            if path.len() != 2 || path[0].ident != "hax_lib" {
                continue;
            }
            let span = list.delimiter.span();
            let clause = header
                .get(span.open().byte_range().end..span.close().byte_range().start)
                .ok_or(RANGE)?;
            if path[1].ident == "requires" {
                requires = Some(clause);
            } else if path[1].ident == "ensures" {
                ensures = Some(clause);
            }
        }
        if let Some(t) = t
            && (requires.is_some() != t.requires
                || ensures.is_some() != (t.mode == Mode::Contracts))
        {
            return Err("contract inventory does not match the original attributes".into());
        }
        Ok(Self {
            header,
            signature: header.get(first..sig.end).ok_or(RANGE)?,
            requires,
            ensures,
            body: item.get(start..end).ok_or(RANGE)?,
            owner,
            mode: if let Some(t) = t {
                t.mode
            } else if ensures.is_some() || requires.is_some() {
                Mode::Contracts
            } else {
                Mode::PanicFreedom
            },
            types: t.map_or(&[], |t| t.types.as_slice()),
        })
    }
}

pub(super) struct Source<'a> {
    text: &'a str,
    scan: &'a Scan,
    functions: BTreeMap<&'a str, Function<'a>>,
    definitions: BTreeMap<String, &'a str>,
}

impl<'a> Source<'a> {
    // The caller has already scanned these same bytes with the input guards.
    pub(super) fn new(text: &'a str, scan: &'a Scan) -> Result<Self, String> {
        Self::including(text, scan, None)
    }

    // The proof inventory can omit a function that the PBT harness can run,
    // including a function with only a requires attribute. Preserve the
    // ordinary scan's coverage and compare these original declarations too.
    pub(super) fn including(
        text: &'a str,
        scan: &'a Scan,
        behavior: Option<(&'a [behavior::Target], bool)>,
    ) -> Result<Self, String> {
        let used: BTreeSet<_> = scan.targets.iter().flat_map(|t| &t.types).collect();
        let mut definitions = BTreeMap::new();
        let mut owners = BTreeMap::new();
        if !used.is_empty() || behavior.is_some() {
            let file = syn::parse_file(text).map_err(|_| RANGE)?;
            // syn removes a BOM and a shebang before assigning byte positions.
            let code = text
                .strip_prefix('\u{feff}')
                .unwrap_or(text)
                .strip_prefix(file.shebang.as_deref().unwrap_or(""))
                .ok_or(RANGE)?;
            let offset = text.len() - code.len();
            for item in &file.items {
                let name = match item {
                    // The method scanner uses the same key for T and r#T.
                    Item::Struct(s) => s.ident.unraw().to_string(),
                    Item::Enum(e) => e.ident.unraw().to_string(),
                    Item::Impl(block) => {
                        let header = code
                            .get(
                                block.span().byte_range().start
                                    ..block.brace_token.span.open().byte_range().end,
                            )
                            .ok_or(RANGE)?;
                        for member in &block.items {
                            if let ImplItem::Fn(f) = member {
                                owners.insert(offset + f.span().byte_range().start, header);
                            }
                        }
                        continue;
                    }
                    _ => continue,
                };
                if used.contains(&name) {
                    let definition = code.get(item.span().byte_range()).ok_or(RANGE)?;
                    if definitions.insert(name, definition).is_some() {
                        return Err("ambiguous type definition".into());
                    }
                }
            }
            if definitions.len() != used.len() {
                return Err("missing type definition".into());
            }
        }
        let mut functions = BTreeMap::new();
        for t in &scan.targets {
            let owner = owners.get(&t.start).copied();
            if t.method.is_some() != owner.is_some() {
                return Err(RANGE.into());
            }
            let f = Function::read(text.get(t.start..t.end).ok_or(RANGE)?, Some(t), owner)?;
            if functions.insert(t.name.as_str(), f).is_some() {
                return Err(format!("ambiguous target {}", t.name));
            }
        }
        if let Some((targets, baseline)) = behavior {
            for target in targets {
                for (name, [old, new]) in &target.changed_types {
                    let range = if baseline { old } else { new };
                    definitions.insert(name.clone(), text.get(range.clone()).ok_or(RANGE)?);
                }
                let range = if baseline {
                    &target.baseline
                } else {
                    &target.current
                };
                let Some(range) = range else { continue };
                let name = target.name.as_str();
                if !functions.contains_key(name) {
                    let item = text.get(range.clone()).ok_or(RANGE)?;
                    let owner = owners.get(&range.start).copied();
                    functions.insert(name, Function::read(item, None, owner)?);
                }
            }
        }
        Ok(Self {
            text,
            scan,
            functions,
            definitions,
        })
    }

    // Ignore line numbers and ordering. Repeated exclusions still count.
    fn exclusions(&self) -> Value {
        let mut excluded: Vec<_> = self.scan.excluded.iter().collect();
        excluded.sort_unstable_by_key(|e| (e.kind, &e.name, e.explicit_contract, &e.reason));
        Value::Array(excluded.into_iter().map(|e| json!({
            "kind": e.kind, "name": e.name, "explicit_contract": e.explicit_contract, "reason": e.reason,
        })).collect())
    }

    pub(super) fn changes(&self, current: &Source<'_>) -> Vec<Value> {
        let mut changes = Vec::new();
        let mut record = |target: Option<&str>, kind: &str, before: Value, after: Value| {
            if before != after {
                changes.push(json!({"target":target, "kind":kind, "before":before, "after":after}));
            }
        };
        record(
            None,
            "scope",
            self.scan.scope.to_string().into(),
            current.scan.scope.to_string().into(),
        );
        record(None, "exclusions", self.exclusions(), current.exclusions());
        record(
            None,
            "excludes_debug",
            self.scan.excludes_debug.into(),
            current.scan.excludes_debug.into(),
        );
        let types: BTreeSet<_> = self
            .definitions
            .keys()
            .chain(current.definitions.keys())
            .collect();
        for name in types {
            record(
                Some(name),
                "type_definition",
                json!(self.definitions.get(name)),
                json!(current.definitions.get(name)),
            );
        }
        for (&name, a) in &self.functions {
            let Some(b) = current.functions.get(name) else {
                record(Some(name), "target_removed", a.header.into(), Value::Null);
                continue;
            };
            if a.owner != b.owner {
                record(Some(name), "impl_header", a.owner.into(), b.owner.into());
            }
            if a.mode != b.mode {
                record(
                    Some(name),
                    "mode",
                    a.mode.to_string().into(),
                    b.mode.to_string().into(),
                );
            }
            if a.header == b.header {
                continue;
            }
            record(Some(name), "requires", a.requires.into(), b.requires.into());
            record(Some(name), "ensures", a.ensures.into(), b.ensures.into());
            record(
                Some(name),
                "signature",
                a.signature.into(),
                b.signature.into(),
            );
            if (a.requires, a.ensures, a.signature) == (b.requires, b.ensures, b.signature) {
                record(Some(name), "header", a.header.into(), b.header.into());
            }
        }
        for (&name, b) in &current.functions {
            if !self.functions.contains_key(name) {
                record(Some(name), "target_added", Value::Null, b.header.into());
            }
        }
        changes
    }

    // Keep everything from the baseline except the contents of the selected
    // blocks. Match bodies by qualified name, never by source order.
    pub(super) fn with_bodies(
        &self,
        current: &Source<'_>,
        selector: Option<&str>,
    ) -> Result<Option<String>, String> {
        if self.scan.scope != current.scan.scope
            || self.exclusions() != current.exclusions()
            || self.definitions != current.definitions
            || self.functions.len() != current.functions.len()
        {
            return Ok(None);
        }
        let mut out = String::new();
        let mut from = 0;
        for t in &self.scan.targets {
            let old = &self.functions[t.name.as_str()];
            let Some(new) = current.functions.get(t.name.as_str()) else {
                return Ok(None);
            };
            if old.signature != new.signature || old.types != new.types {
                return Ok(None);
            }
            let start = t.start + old.header.len();
            out.push_str(self.text.get(from..start).ok_or(RANGE)?);
            out.push_str(new.body);
            from = start + old.body.len();
        }
        out.push_str(self.text.get(from..).ok_or(RANGE)?);
        let scan = verificable::scan(&out, selector).map_err(|e| e.to_string())?;
        let rebuilt = Source::new(&out, &scan)?;
        if !scan.blockers.is_empty()
            || !self.changes(&rebuilt).is_empty()
            || current
                .functions
                .iter()
                .any(|(name, f)| rebuilt.functions.get(name).is_none_or(|r| r.body != f.body))
        {
            return Err("could not preserve the baseline declarations and current bodies".into());
        }
        Ok(Some(out))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rebuild(base: &str, current: &str, selector: Option<&str>) -> String {
        let old = verificable::scan(base, selector).unwrap();
        let new = verificable::scan(current, selector).unwrap();
        assert!(old.blockers.is_empty(), "{old:?}");
        assert!(new.blockers.is_empty(), "{new:?}");
        let old = Source::new(base, &old).unwrap();
        let new = Source::new(current, &new).unwrap();
        old.with_bodies(&new, selector).unwrap().unwrap()
    }

    #[test]
    fn keeps_exact_baseline_bytes_outside_bodies_and_matches_by_name() {
        let header = "\u{feff}// α\r\n/// 🦀 { \r\n#[hax_lib::ensures(|r| { r == x })]\r\n\
                      pub fn first(x: u8) -> u8 /* { */ {";
        let second = "#[hax_lib::ensures(|r| r == y)] fn second(y: u8) -> u8 {";
        let base = format!("{header} x }}\r\n{second} y }}\r\n");
        let current = format!(
            "{second} /* }} */ 7 }}\n#[hax_lib::requires(x < 5)]\n\
             #[hax_lib::ensures(|r| true)] pub fn first(x: u8) -> u8 {{ if x == 0 {{ 0 }} else {{ x }} }}"
        );
        assert_eq!(
            rebuild(&base, &current, None),
            format!("{header} if x == 0 {{ 0 }} else {{ x }} }}\r\n{second} /* }} */ 7 }}\r\n")
        );
    }

    #[test]
    fn selected_method_recheck_keeps_the_old_policy_and_the_unselected_body() {
        let base = include_str!("../../../demo/quota/quota.rs");
        let current = base
            .replace("amount > 0", "amount > 1")
            .replace("ticket ==", "ticket !=");
        let (head, tail) = base.rsplit_once("amount > 0").unwrap();
        let expected = format!("{head}amount > 1{tail}");
        assert_eq!(
            rebuild(base, &current, Some("Quota::try_reserve")),
            expected
        );
    }
}
