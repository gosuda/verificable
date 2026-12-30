//! Expressions that can be copied into another scope without importing
//! helpers, running arbitrary setup, or depending on a hidden constant.
use super::text;
use std::collections::BTreeSet;
use syn::{
    Block, Expr, FnArg, ItemFn, Lit, Pat, ReturnType, Stmt, Type,
    visit::{self, Visit},
};

pub(super) fn ty(ty: &Type) -> Option<String> {
    let Type::Path(p) = ty else { return None };
    let name = p.path.get_ident()?.to_string();
    (p.qself.is_none() && primitive(&name)).then_some(name)
}

pub(super) const PRIMITIVES: &[&str] = &[
    "u8", "u16", "u32", "u64", "usize", "i8", "i16", "i32", "i64", "isize", "bool",
];

fn primitive(name: &str) -> bool {
    PRIMITIVES.contains(&name)
}

pub(super) fn binding(pat: &Pat) -> Option<String> {
    let Pat::Ident(id) = pat else { return None };
    (id.by_ref.is_none()
        && id.mutability.is_none()
        && id.subpat.is_none()
        && id.attrs.is_empty()
        && !id
            .ident
            .to_string()
            .trim_start_matches("r#")
            .starts_with("__verificable"))
    .then(|| id.ident.to_string())
}

pub(super) fn local(local: &syn::Local) -> Option<(String, &Expr)> {
    let init = local.init.as_ref()?;
    if !local.attrs.is_empty() || local.modifiers.require_empty().is_err() || init.diverge.is_some()
    {
        return None;
    }
    let pat = match &local.pat {
        Pat::Type(p) if p.attrs.is_empty() && ty(&p.ty).is_some() => &*p.pat,
        p => p,
    };
    Some((binding(pat)?, &init.expr))
}

pub(super) fn fixed(expr: &Expr) -> bool {
    match expr {
        Expr::Lit(l) => l.attrs.is_empty() && matches!(l.lit, Lit::Int(_) | Lit::Bool(_)),
        Expr::Unary(u) => {
            u.attrs.is_empty()
                && matches!(u.op, syn::UnOp::Neg(_))
                && matches!(u.expr.as_ref(), Expr::Lit(l) if l.attrs.is_empty() && matches!(l.lit, Lit::Int(_)))
        }
        Expr::Path(p) => limit(p),
        _ => false,
    }
}

fn primitive_member(p: &syn::ExprPath) -> Option<&syn::Ident> {
    let segments = &p.path.segments;
    if !p.attrs.is_empty()
        || p.qself.is_some()
        || p.path.leading_colon.is_some()
        || segments.len() != 2
        || !segments.iter().all(|s| s.arguments.is_none())
        || !primitive(&segments[0].ident.to_string())
    {
        return None;
    }
    Some(&segments[1].ident)
}

fn limit(p: &syn::ExprPath) -> bool {
    primitive_member(p).is_some_and(|id| id == "MIN" || id == "MAX")
}

#[derive(Default)]
struct Scalar {
    names: BTreeSet<String>,
    unsupported: bool,
}

impl<'ast> Visit<'ast> for Scalar {
    fn visit_attribute(&mut self, _: &'ast syn::Attribute) {
        self.unsupported = true;
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Lit(l) if matches!(l.lit, Lit::Int(_) | Lit::Bool(_)) => {}
            Expr::Path(p) if limit(p) => {}
            Expr::Path(p) if p.qself.is_none() && p.path.get_ident().is_some() => {
                self.names.insert(p.path.segments[0].ident.to_string());
            }
            Expr::Binary(_) | Expr::Paren(_) | Expr::If(_) | Expr::Block(_) => {}
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Not(_) | syn::UnOp::Neg(_)) => {}
            Expr::Cast(c) if ty(&c.ty).is_some() => {}
            Expr::MethodCall(c)
                if c.turbofish.is_none()
                    && matches!(
                        c.method.to_string().as_str(),
                        "min"
                            | "max"
                            | "clamp"
                            | "abs"
                            | "abs_diff"
                            | "saturating_add"
                            | "saturating_sub"
                            | "saturating_mul"
                            | "wrapping_add"
                            | "wrapping_sub"
                            | "wrapping_mul"
                            | "count_ones"
                            | "is_power_of_two"
                            | "rotate_left"
                            | "rotate_right"
                            | "reverse_bits"
                            | "swap_bytes"
                    ) => {}
            Expr::Call(c)
                if c.attrs.is_empty()
                    && c.args.len() == 1
                    && matches!(c.func.as_ref(), Expr::Path(p)
                    if primitive_member(p).is_some_and(|id| id == "from")) =>
            {
                self.visit_expr(&c.args[0]);
                return;
            }
            _ => {
                self.unsupported = true;
                return;
            }
        }
        visit::visit_expr(self, expr);
    }

    fn visit_block(&mut self, block: &'ast Block) {
        match block.stmts.as_slice() {
            [Stmt::Expr(e, None)] => self.visit_expr(e),
            _ => self.unsupported = true,
        }
    }
}

pub(super) fn variables(expr: &Expr) -> Option<BTreeSet<String>> {
    let mut visitor = Scalar::default();
    visitor.visit_expr(expr);
    (!visitor.unsupported).then_some(visitor.names)
}

#[derive(Clone)]
pub(super) struct Function {
    pub types: Vec<String>,
    pub output: String,
    pub requires: Option<String>,
    pub ensures: Option<String>,
}

pub(super) fn plain(f: &ItemFn) -> bool {
    let sig = &f.sig;
    sig.asyncness.is_none()
        && matches!(sig.safety, syn::Safety::Default)
        && sig.generics.params.is_empty()
        && sig.generics.where_clause.is_none()
        && sig.variadic.is_none()
        && sig.abi.is_none()
        && f.modifiers.require_empty().is_ok()
}

fn predicate(code: &str, expr: &Expr, params: &[String], result: Option<&str>) -> Option<String> {
    let mut used = variables(expr)?;
    // A postcondition independent of the result cannot check this call.
    let bind_result = if let Some(name) = result {
        if !used.remove(name)
            || params
                .iter()
                .any(|p| p.trim_start_matches("r#") == name.trim_start_matches("r#"))
        {
            return None;
        }
        format!("let {name} = __verificable_value; ")
    } else {
        String::new()
    };
    let bindings = params
        .iter()
        .map(|p| if used.remove(p) { p.as_str() } else { "_" })
        .collect::<Vec<_>>()
        .join(", ");
    if !used.is_empty() {
        return None;
    }
    let condition = text(code, expr);
    Some(format!(
        "{{ let ({bindings},) = __verificable_input; {bind_result}{condition} }}"
    ))
}

pub(super) fn function(f: &ItemFn, code: &str) -> Option<Function> {
    let ReturnType::Type(_, output) = &f.sig.output else {
        return None;
    };
    let output = ty(output)?;
    if !plain(f) || !(1..=4).contains(&f.sig.inputs.len()) {
        return None;
    }
    let mut params = Vec::new();
    let mut types = Vec::new();
    for input in &f.sig.inputs {
        let FnArg::Typed(param) = input else {
            return None;
        };
        if !param.attrs.is_empty() {
            return None;
        }
        params.push(match param.pat.as_ref() {
            Pat::Wild(p) if p.attrs.is_empty() => "_".to_owned(),
            p => binding(p)?,
        });
        types.push(ty(&param.ty)?);
    }
    let mut requires = None;
    let mut ensures = None;
    for attr in &f.attrs {
        let path = attr.path();
        if [
            "doc", "inline", "must_use", "allow", "deny", "warn", "forbid", "cold",
        ]
        .iter()
        .any(|n| path.is_ident(n))
        {
            continue;
        }
        if path.segments.len() != 2 || path.segments[0].ident != "hax_lib" {
            return None;
        }
        match path.segments[1].ident.to_string().as_str() {
            "requires" if requires.is_none() => {
                requires = Some(predicate(code, &attr.parse_args().ok()?, &params, None)?);
            }
            "ensures" if ensures.is_none() => {
                let post: syn::ExprClosure = attr.parse_args().ok()?;
                if post.inputs.len() != 1
                    || post.asyncness.is_some()
                    || !matches!(post.output, ReturnType::Default)
                {
                    return None;
                }
                let result = binding(&post.inputs[0])?;
                ensures = Some(predicate(code, &post.body, &params, Some(&result))?);
            }
            _ => return None,
        }
    }
    // Do not start calling arbitrary code with new inputs, even if an
    // assertion or a postcondition happens to be in the supported grammar.
    let (Stmt::Expr(value, None), setup) = f.block.stmts.split_last()? else {
        return None;
    };
    let mut visible: BTreeSet<_> = params.into_iter().collect();
    for stmt in setup {
        let Stmt::Local(binding) = stmt else {
            return None;
        };
        let (name, init) = local(binding)?;
        if !variables(init)?.is_subset(&visible) || !visible.insert(name) {
            return None;
        }
    }
    if !variables(value)?.is_subset(&visible) {
        return None;
    }
    Some(Function {
        types,
        output,
        requires,
        ensures,
    })
}
