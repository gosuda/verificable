//! Work around hax 0.5.1 lowering a Rust comparison on the left of
//! boolean equality to a Lean Prop in a Bool context. Only normalize the
//! temporary extraction input, after validating the standalone scalar file.
use std::collections::BTreeMap;
use syn::spanned::Spanned;
use syn::{BinOp, Expr, FnArg, Item, Lit, Pat, ReturnType, Type, UnOp};

type Bindings = BTreeMap<String, &'static str>;

fn bind(vars: &mut Bindings, pat: &Pat, ty: &Type) -> Option<()> {
    let (Pat::Ident(pat), Type::Path(ty)) = (pat, ty) else {
        return None;
    };
    if pat.by_ref.is_some() || pat.subpat.is_some() || ty.qself.is_some() {
        return None;
    }
    let scalar = ["bool", "u8", "u16", "u32", "u64"]
        .into_iter()
        .find(|name| ty.path.is_ident(*name))?;
    vars.insert(pat.ident.to_string(), scalar)
        .is_none()
        .then_some(())
}

fn bindings(sig: &syn::Signature, post: &syn::ExprClosure) -> Option<Bindings> {
    let ReturnType::Type(_, ret) = &sig.output else {
        return None;
    };
    if !sig.generics.params.is_empty() || post.inputs.len() != 1 {
        return None;
    }
    let mut vars = Bindings::new();
    for arg in &sig.inputs {
        let FnArg::Typed(arg) = arg else { return None };
        bind(&mut vars, &arg.pat, &arg.ty)?;
    }
    // Skip a result binder that shadows a parameter.
    bind(&mut vars, post.inputs.first()?, ret)?;
    Some(vars)
}

fn inner(mut e: &Expr) -> &Expr {
    while let Expr::Paren(p) = e {
        e = &p.expr;
    }
    e
}

fn variable(expr: &Expr, vars: &Bindings) -> Option<&'static str> {
    let Expr::Path(p) = inner(expr) else {
        return None;
    };
    if p.qself.is_some() {
        return None;
    }
    vars.get(&p.path.get_ident()?.to_string()).copied()
}

// A known unsigned operand fixes the type of an unsuffixed integer literal.
// Do not guess types for arithmetic, calls, blocks or local bindings.
fn comparison(expr: &Expr, vars: &Bindings) -> bool {
    let Expr::Binary(b) = inner(expr) else {
        return false;
    };
    if !matches!(
        b.op,
        BinOp::Lt(_) | BinOp::Le(_) | BinOp::Gt(_) | BinOp::Ge(_) | BinOp::Eq(_) | BinOp::Ne(_)
    ) {
        return false;
    }
    let Some(ty) = variable(&b.left, vars).filter(|ty| *ty != "bool") else {
        return false;
    };
    match inner(&b.right) {
        Expr::Lit(l) => matches!(&l.lit, Lit::Int(i) if i.suffix().is_empty() || i.suffix() == ty),
        rhs => variable(rhs, vars) == Some(ty),
    }
}

fn boolean(expr: &Expr, vars: &Bindings) -> bool {
    match inner(expr) {
        Expr::Lit(l) => matches!(l.lit, Lit::Bool(_)),
        Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => boolean(&u.expr, vars),
        Expr::Binary(b) if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) => {
            boolean(&b.left, vars) && boolean(&b.right, vars)
        }
        e => comparison(e, vars) || variable(e, vars) == Some("bool"),
    }
}

fn collect(expr: &Expr, vars: &Bindings, edits: &mut Vec<(proc_macro2::Span, proc_macro2::Span)>) {
    let Expr::Binary(b) = inner(expr) else { return };
    match b.op {
        BinOp::And(_) | BinOp::Or(_) => {
            collect(&b.left, vars, edits);
            collect(&b.right, vars, edits);
        }
        BinOp::Eq(_) if comparison(&b.left, vars) && boolean(&b.right, vars) => {
            edits.push((b.span(), b.op.span()));
        }
        _ => {}
    }
}

/// Returns `Some` only when the caller must report an equivalent rewrite.
/// Only descend through conjunctions, disjunctions and parentheses. This
/// prevents binding changes and overlapping or recursively duplicated edits.
pub(crate) fn normalize(source: &str, mode: &str) -> syn::Result<Option<String>> {
    let mut edits = Vec::new();
    for item in syn::parse_file(source)?.items {
        let f = match item {
            Item::Fn(f) => f,
            Item::Mod(m) if m.ident == "tests" => continue,
            // In particular, never infer primitive types through a local alias.
            _ => return Ok(None),
        };
        for attr in &f.attrs {
            let path = attr.path();
            if path.leading_colon.is_some()
                || path.segments.len() != 2
                || path.segments[0].ident != "hax_lib"
                || path.segments[1].ident != "ensures"
            {
                continue;
            }
            let post: syn::ExprClosure = attr.parse_args()?;
            if let Some(vars) = bindings(&f.sig, &post) {
                collect(&post.body, &vars, &mut edits);
            }
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    let bom = if source.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut out = String::with_capacity(source.len());
    let mut pos = 0;
    for (expr, op) in edits {
        let span = expr.byte_range();
        let eq = op.byte_range();
        let bad_range = || syn::Error::new(expr, "invalid boolean equality source span");
        let start = span.start + bom;
        let end = span.end + bom;
        let text = source.get(start..end).ok_or_else(bad_range)?;
        if source.get(eq.start + bom..eq.end + bom) != Some("==")
            || expr.source_text().as_deref() != Some(text)
        {
            return Err(bad_range());
        }
        let lhs = source.get(start..eq.start + bom).ok_or_else(bad_range)?;
        let rhs = source
            .get(eq.end + bom..end)
            .ok_or_else(bad_range)?
            .trim_start();
        out.push_str(source.get(pos..start).ok_or_else(bad_range)?);
        // Compare equivalent ways of keeping a comparison in a Bool context.
        let rendered = match mode {
            "negation" => format!("(if {lhs}{{ {rhs} }} else {{ !({rhs}) }})"),
            "lhs" => format!("(if {lhs}{{ true }} else {{ false }}) == {rhs}"),
            "negative-arm" => {
                format!("(if {lhs}{{ {rhs} }} else if {rhs} {{ false }} else {{ true }})")
            }
            "literal-arms" => format!(
                "(if {lhs}{{ if {rhs} {{ true }} else {{ false }} }} else if {rhs} {{ false }} else {{ true }})"
            ),
            "bytes" => {
                format!("(if {lhs}{{ 1u8 }} else {{ 0u8 }}) == (if {rhs} {{ 1u8 }} else {{ 0u8 }})")
            }
            _ => panic!("unknown comparison mode"),
        };
        out.push_str(&rendered);
        pos = end;
    }
    out.push_str(&source[pos..]);
    Ok(Some(out))
}

fn main() {
    let mut args = std::env::args().skip(1);
    let source = std::fs::read_to_string(args.next().unwrap()).unwrap();
    let mode = args.next().unwrap();
    let normalized = normalize(&source, &mode).unwrap().unwrap();
    syn::parse_file(&normalized).unwrap();
    print!("{normalized}");
}
