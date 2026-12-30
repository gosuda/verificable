//! Follow a single call in an ordinary unit test. Only vary distinct,
//! named scalar literals. A value asserted for just one example stays fixed.
use super::{
    Predicate, ordinary,
    scalar::{binding, comparison, ident, primitive, shape, ungroup},
};
use std::collections::BTreeSet;
use syn::{
    Expr, Item, ItemFn, Macro, Pat, Stmt, Token, UseTree, punctuated::Punctuated, spanned::Spanned,
};

struct Context<'a> {
    name: &'a str,
    params: &'a [String],
    body: &'a str,
    nested: bool,
    imported: bool,
}

pub(super) fn find(items: &[Item], name: &str, params: &[String], body: &str) -> Option<Predicate> {
    let root = Context {
        name,
        params,
        body,
        nested: false,
        imported: true,
    };
    items.iter().find_map(|item| match item {
        Item::Fn(f) => root.test(f),
        Item::Mod(m) if m.attrs.iter().all(ordinary) => {
            let (_, children) = m.content.as_ref()?;
            let mut context = Context {
                nested: true,
                imported: false,
                ..root
            };
            for child in children {
                match child {
                    Item::Use(u) if u.attrs.is_empty() && u.leading_colon.is_none() => {
                        let UseTree::Path(path) = &u.tree else {
                            return None;
                        };
                        if !(path.ident == "super" || path.ident == "crate")
                            || !matches!(&*path.tree, UseTree::Glob(_))
                                && !matches!(&*path.tree, UseTree::Name(n) if n.ident == name)
                        {
                            return None;
                        }
                        context.imported = true;
                    }
                    Item::Fn(f) if f.sig.ident != name && f.attrs.iter().all(ordinary) => {}
                    _ => return None,
                }
            }
            children.iter().find_map(|child| match child {
                Item::Fn(f) => context.test(f),
                _ => None,
            })
        }
        _ => None,
    })
}

fn comparison_args(mac: &Macro) -> Option<(Expr, &'static str, Expr)> {
    let args = mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        .ok()?;
    let mut args = args.into_iter();
    let first = args.next()?;
    if mac.path.is_ident("assert") && args.len() == 0 {
        let Expr::Binary(b) = ungroup(&first) else {
            return None;
        };
        if !b.attrs.is_empty() {
            return None;
        }
        return Some((*b.left.clone(), comparison(&b.op)?, *b.right.clone()));
    }
    let op = if mac.path.is_ident("assert_eq") {
        "=="
    } else if mac.path.is_ident("assert_ne") {
        "!="
    } else {
        return None;
    };
    let second = args.next()?;
    args.next().is_none().then_some((first, op, second))
}

fn literal(expr: &Expr) -> bool {
    let expr = ungroup(expr);
    matches!(expr, Expr::Lit(_) | Expr::Unary(_)) && shape(expr, &[]).is_some()
}

impl Context<'_> {
    fn call(&self, expr: &Expr, fixed: &BTreeSet<String>) -> Option<Vec<String>> {
        let Expr::Call(call) = ungroup(expr) else {
            return None;
        };
        let Expr::Path(path) = call.func.as_ref() else {
            return None;
        };
        let segments = &path.path.segments;
        if !call.attrs.is_empty()
            || !path.attrs.is_empty()
            || path.qself.is_some()
            || path.path.leading_colon.is_some()
            || segments.iter().any(|s| !s.arguments.is_none())
            || segments.last()?.ident != self.name
            || call.args.len() != self.params.len()
        {
            return None;
        }
        match segments.len() {
            1 if self.imported && !fixed.contains(self.name) => {}
            2 if segments[0].ident == "crate" || self.nested && segments[0].ident == "super" => {}
            _ => return None,
        }
        let mut names = Vec::new();
        for arg in &call.args {
            let name = ident(arg)?;
            if !fixed.contains(&name) || names.contains(&name) {
                return None;
            }
            names.push(name);
        }
        Some(names)
    }

    fn test(&self, f: &ItemFn) -> Option<Predicate> {
        if !f.attrs.iter().any(|a| a.path().is_ident("test"))
            || f.attrs.iter().any(|a| {
                !ordinary(a) || a.path().is_ident("ignore") || a.path().is_ident("should_panic")
            })
            || !f.sig.inputs.is_empty()
            || f.sig.asyncness.is_some()
        {
            return None;
        }
        let mut fixed = BTreeSet::new();
        let mut bound: Option<(String, Vec<String>)> = None;
        // An item or import at the end of a block can shadow names in
        // earlier statements. Validate the whole block before returning.
        let mut predicate = None;
        for statement in &f.block.stmts {
            let mac = match statement {
                Stmt::Local(local)
                    if local.attrs.is_empty() && local.modifiers.require_empty().is_ok() =>
                {
                    let init = local.init.as_ref()?;
                    let pat = match &local.pat {
                        Pat::Type(p) if p.attrs.is_empty() && primitive(&p.ty).is_some() => &p.pat,
                        p => p,
                    };
                    let name = binding(pat)?;
                    if init.diverge.is_some()
                        || fixed.contains(&name)
                        || bound.as_ref().is_some_and(|(n, _)| n == &name)
                    {
                        return None;
                    }
                    if literal(&init.expr) {
                        fixed.insert(name);
                    } else if bound.is_none() {
                        bound = Some((name, self.call(&init.expr, &fixed)?));
                    } else {
                        return None;
                    }
                    continue;
                }
                Stmt::Macro(m) if m.attrs.is_empty() => &m.mac,
                Stmt::Expr(Expr::Macro(m), _) if m.attrs.is_empty() => &m.mac,
                _ => return None,
            };
            let (left, op, right) = comparison_args(mac)?;
            let result = |expr: &Expr| {
                if let Some((name, args)) = &bound
                    && ident(expr).as_ref() == Some(name)
                {
                    return Some(args.clone());
                }
                self.call(expr, &fixed)
            };
            let (args, other, reversed) = match (result(&left), result(&right)) {
                (Some(args), None) => (args, right, false),
                (None, Some(args)) => (args, left, true),
                _ => return None,
            };
            if literal(&other) {
                continue;
            }
            let input = ident(&other)?;
            let param = &self.params[args.iter().position(|name| name == &input)?];
            if param == self.body || predicate.is_some() {
                continue;
            }
            let mut result = String::from("result");
            while self.params.contains(&result) {
                result.push('_');
            }
            let property = if reversed {
                format!("{param} {op} {result}")
            } else {
                format!("{result} {op} {param}")
            };
            predicate = Some(Predicate {
                kind: "assertion",
                span: mac.span(),
                result,
                property,
            });
        }
        predicate
    }
}
