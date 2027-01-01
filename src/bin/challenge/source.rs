//! Edit one predicate in the original UTF-8 source. Keep ranges relative to
//! the selected item until the last step, so a BOM or an earlier item cannot
//! shift an edit into another function.
use super::{Check, Problem, query::Parameter};
use serde::Serialize;
use std::{collections::HashSet, ops::Range};
use syn::{BinOp, Expr, FnArg, Pat, ReturnType, Stmt, spanned::Spanned};
use verificable::Selected;

pub(super) struct Subject<'a> {
    item: &'a str,
    offset: usize,
    pub inputs: Vec<Parameter>,
    pub result: Parameter,
    pub body: &'a str,
    pub requires: Option<Expr>,
    pub ensures: Expr,
    insert: usize,
    pre_attr: Option<Range<usize>>,
}

fn unsupported() -> Problem {
    Problem::unsupported(
        "Expected a closed, single-expression scalar function with an explicit postcondition.",
    )
}

pub(super) fn tail(block: &syn::Block) -> Check<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(value, None)] => Ok(value),
        _ => Err(unsupported()),
    }
}

// Scan has checked the enclosing file, bindings and syntax. Exclude even
// supported proof targets that introduce new scopes or call other functions.
fn simple(expr: &Expr) -> Check<()> {
    match expr {
        Expr::Lit(_) | Expr::Path(_) => Ok(()),
        Expr::Paren(p) => simple(&p.expr),
        Expr::Unary(u) => simple(&u.expr),
        Expr::Binary(b) => {
            simple(&b.left)?;
            simple(&b.right)
        }
        Expr::Block(b) => simple(tail(&b.block)?),
        Expr::If(i) => {
            simple(&i.cond)?;
            simple(tail(&i.then_branch)?)?;
            simple(&i.else_branch.as_ref().ok_or_else(unsupported)?.1)
        }
        _ => Err(unsupported()),
    }
}

fn parameter(pat: &Pat, ty: &syn::Type) -> Check<Parameter> {
    let (Pat::Ident(pat), syn::Type::Path(ty)) = (pat, ty) else {
        return Err(unsupported());
    };
    let ty = ty.path.get_ident().ok_or_else(unsupported)?.to_string();
    if !matches!(ty.as_str(), "u8" | "u16" | "u32" | "u64" | "bool") {
        return Err(unsupported());
    }
    Ok(Parameter {
        name: pat.ident.to_string(),
        ty,
    })
}

impl<'a> Subject<'a> {
    pub fn read(source: &'a str, target: &Selected) -> Check<Self> {
        if target.mode != verificable::Mode::Contracts || target.method.is_some() {
            return Err(unsupported());
        }
        let item = source
            .get(target.start..target.end)
            .ok_or_else(unsupported)?;
        let f: syn::ItemFn = syn::parse_str(item).map_err(|_| unsupported())?;
        let ReturnType::Type(_, ty) = &f.sig.output else {
            return Err(unsupported());
        };
        let mut inputs = Vec::new();
        for arg in &f.sig.inputs {
            let FnArg::Typed(arg) = arg else {
                return Err(unsupported());
            };
            inputs.push(parameter(&arg.pat, &arg.ty)?);
        }
        let mut requires = None;
        let mut pre_attr = None;
        let mut ensures = None;
        for attr in &f.attrs {
            if attr.path().is_ident("doc") {
                continue;
            }
            let path = &attr.path().segments;
            if path.len() != 2 || path[0].ident != "hax_lib" {
                return Err(unsupported());
            }
            if path[1].ident == "requires" {
                pre_attr = Some(attr.span().byte_range());
                let cond: Expr = attr.parse_args().map_err(|_| unsupported())?;
                simple(&cond)?;
                requires = Some(cond);
            } else if path[1].ident == "ensures" {
                let post: syn::ExprClosure = attr.parse_args().map_err(|_| unsupported())?;
                let result = parameter(post.inputs.first().ok_or_else(unsupported)?, ty)?;
                simple(&post.body)?;
                ensures = Some((result, *post.body, attr.span().byte_range().start));
            }
        }
        let (result, ensures, insert) = ensures.ok_or_else(unsupported)?;
        let names = inputs.iter().map(|p| &p.name).collect::<HashSet<_>>();
        if names.contains(&result.name) || names.len() != inputs.len() {
            return Err(Problem::unsupported(
                "The result and arguments must have distinct names.",
            ));
        }
        if inputs.len() > 16 || item.len() > 32768 {
            return Err(Problem::unsupported(
                "Challenge supports up to 16 arguments and 32 KiB per function.",
            ));
        }
        simple(tail(&f.block)?)?;
        let body = item
            .get(f.block.span().byte_range())
            .ok_or_else(unsupported)?;
        Ok(Self {
            item,
            offset: target.start,
            inputs,
            result,
            body,
            requires,
            ensures,
            insert,
            pre_attr,
        })
    }

    pub fn text(&self, expr: &Expr) -> &'a str {
        &self.item[expr.span().byte_range()]
    }

    pub fn pre(&self) -> &'a str {
        self.requires.as_ref().map_or("true", |e| self.text(e))
    }

    pub fn post(&self) -> &'a str {
        self.text(&self.ensures)
    }

    pub fn variables(&self) -> Vec<Parameter> {
        let mut vars = self.inputs.clone();
        vars.push(self.result.clone());
        vars
    }
}

#[derive(Serialize)]
pub(super) struct Edit {
    pub kind: &'static str,
    pub contract: &'static str,
    pub start: usize,
    pub end: usize,
    pub before: String,
    pub after: String,
}

impl Edit {
    pub fn apply(&self, original: &str) -> String {
        let mut copy = original.to_owned();
        copy.replace_range(self.start..self.end, &self.after);
        copy
    }
}

pub(super) struct Clause<'a> {
    pub expr: &'a Expr,
    remove: Option<Range<usize>>,
}

pub(super) fn clauses(expr: &Expr) -> Vec<Clause<'_>> {
    // Delete the operand and its adjacent &&. Retain the exact bytes of
    // the surviving operands even for grouped or repeated clauses.
    fn split<'a>(expr: &'a Expr, remove: Option<Range<usize>>, out: &mut Vec<Clause<'a>>) {
        match expr {
            Expr::Paren(e) => split(&e.expr, remove, out),
            Expr::Binary(e) if matches!(e.op, BinOp::And(_)) => {
                let left = e.left.span().byte_range();
                let right = e.right.span().byte_range();
                split(&e.left, Some(left.start..right.start), out);
                split(&e.right, Some(left.end..right.end), out);
            }
            _ => out.push(Clause { expr, remove }),
        }
    }
    let mut out = Vec::new();
    split(expr, None, &mut out);
    out
}

impl Subject<'_> {
    // For an open bound like x < 255, excluding the type maximum would
    // test nothing new. Move that literal in by one to challenge 254.
    fn tighter_bound(&self, b: &syn::ExprBinary) -> Option<(Range<usize>, String)> {
        let (var, lit, increase) = match (&*b.left, b.op, &*b.right) {
            (Expr::Path(v), BinOp::Gt(_), Expr::Lit(n))
            | (Expr::Lit(n), BinOp::Lt(_), Expr::Path(v)) => (v, n, true),
            (Expr::Path(v), BinOp::Lt(_), Expr::Lit(n))
            | (Expr::Lit(n), BinOp::Gt(_), Expr::Path(v)) => (v, n, false),
            _ => return None,
        };
        let syn::Lit::Int(value) = &lit.lit else {
            return None;
        };
        let name = var.path.get_ident()?;
        let input = self.inputs.iter().find(|p| *name == p.name)?;
        let n = value.base10_parse::<u64>().ok()?;
        let next = if increase {
            n.checked_add(1)?
        } else {
            n.checked_sub(1)?
        };
        input.accepts(super::query::Scalar::Number(next)).then(|| {
            (
                value.span().byte_range(),
                format!("{next}{}", value.suffix()),
            )
        })
    }

    pub fn edits(&self) -> Check<Vec<Edit>> {
        let mut edits = Vec::new();
        let mut add = |kind, contract, range: Range<usize>, after: String| {
            let before = &self.item[range.clone()];
            if before != after {
                edits.push(Edit {
                    kind,
                    contract,
                    start: self.offset + range.start,
                    end: self.offset + range.end,
                    before: before.to_owned(),
                    after,
                });
            }
        };
        for (part, expr) in [
            ("requires", self.requires.as_ref()),
            ("ensures", Some(&self.ensures)),
        ] {
            let Some(expr) = expr else { continue };
            let terms = clauses(expr);
            if terms.len() > 16 {
                return Err(Problem::unsupported(
                    "Challenge supports at most 16 conjuncts per predicate.",
                ));
            }
            for term in terms {
                if let Some(range) = term.remove {
                    add("drop_clause", part, range, String::new());
                } else if part == "requires"
                    && let Some(range) = self.pre_attr.clone()
                {
                    add("drop_clause", part, range, String::new());
                }
                // Only edit comparisons in positive conjuncts. For example,
                // replacing < by <= inside !(...) could strengthen the clause.
                let Expr::Binary(b) = term.expr else { continue };
                let changes: &[(&str, &str)] = match b.op {
                    BinOp::Lt(_) => &[("relax_comparison", "<=")],
                    BinOp::Gt(_) => &[("relax_comparison", ">=")],
                    BinOp::Eq(_) => &[("relax_comparison", "<="), ("relax_comparison", ">=")],
                    BinOp::Le(_) if part == "requires" => &[("narrow_domain", "<")],
                    BinOp::Ge(_) if part == "requires" => &[("narrow_domain", ">")],
                    _ => &[],
                };
                for &(kind, op) in changes {
                    add(kind, part, b.op.span().byte_range(), op.into());
                }
                if part == "requires"
                    && let Some((range, replacement)) = self.tighter_bound(b)
                {
                    add("narrow_domain", part, range, replacement);
                }
            }
        }
        add(
            "replace_with_true",
            "ensures",
            self.ensures.span().byte_range(),
            "true".into(),
        );
        for input in &self.inputs {
            for value in input.bounds() {
                let test = format!("{} != {}", input.name, serde_json::json!(value));
                let (range, after) = match &self.requires {
                    Some(expr) => (
                        expr.span().byte_range(),
                        format!("({}) && {test}", self.pre()),
                    ),
                    None => (
                        self.insert..self.insert,
                        format!("#[hax_lib::requires({test})]\n"),
                    ),
                };
                add("narrow_domain", "requires", range, after);
            }
        }
        Ok(edits)
    }
}
