//! hax 0.5.1 can pass a Lean proposition such as `(x < y) = b` or
//! `(r = true) = b` to `ok` where a Bool is required.
//! Normalize only the temporary extraction copy after validating the
//! standalone scalar input. Never edit the generated proof.
use crate::input::simple_name;
use proc_macro2::Span;
use std::collections::BTreeMap;
use syn::spanned::Spanned;
use syn::{BinOp, Expr, FnArg, Item, Lit, Pat, ReturnType, Type, UnOp};

type Bindings = BTreeMap<String, &'static str>;

fn bind(vars: &mut Bindings, pat: &Pat, ty: &Type) -> Option<()> {
    let (Pat::Ident(pat), Type::Path(ty)) = (pat, ty) else {
        return None;
    };
    if pat.by_ref.is_some()
        || pat.mutability.is_some()
        || pat.subpat.is_some()
        || ty.qself.is_some()
    {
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
    if !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
        || post.inputs.len() != 1
    {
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

struct Equality {
    expr: Span,
    op: Span,
    saved_left: Option<String>,
}

fn binary(expr: &Expr) -> Option<&syn::ExprBinary> {
    let Expr::Binary(b) = inner(expr) else {
        return None;
    };
    Some(b)
}

fn unsigned_literal(expr: &Expr, ty: &str) -> Option<u64> {
    let Expr::Lit(l) = inner(expr) else {
        return None;
    };
    let Lit::Int(i) = &l.lit else { return None };
    if !i.suffix().is_empty() && i.suffix() != ty {
        return None;
    }
    match ty {
        "u8" => i.base10_parse::<u8>().ok().map(u64::from),
        "u16" => i.base10_parse::<u16>().ok().map(u64::from),
        "u32" => i.base10_parse::<u32>().ok().map(u64::from),
        "u64" => i.base10_parse().ok(),
        _ => None,
    }
}

// Only the entire postcondition r == (y == 0 || x % y == k). The guard
// and the divisor must name the same parameter. Keep k from the contract,
// independently of the function body.
fn guarded_remainder(post: &syn::ExprClosure, vars: &Bindings) -> Option<Equality> {
    let Pat::Ident(result) = post.inputs.first()? else {
        return None;
    };
    let eq = binary(&post.body)?;
    if !matches!(eq.op, BinOp::Eq(_))
        || simple_name(inner(&eq.left))? != &result.ident
        || variable(&eq.left, vars)? != "bool"
    {
        return None;
    }
    let or = binary(&eq.right)?;
    let guard = binary(&or.left)?;
    let ty = variable(&guard.left, vars)?;
    if !matches!(or.op, BinOp::Or(_))
        || !matches!(guard.op, BinOp::Eq(_))
        || unsigned_literal(&guard.right, ty)? != 0
    {
        return None;
    }
    let test = binary(&or.right)?;
    let rem = binary(&test.left)?;
    if !matches!(test.op, BinOp::Eq(_))
        || !matches!(rem.op, BinOp::Rem(_))
        || simple_name(inner(&rem.right))? != simple_name(inner(&guard.left))?
        || variable(&rem.left, vars)? != ty
        || unsigned_literal(&test.right, ty).is_none()
    {
        return None;
    }

    // All names used in this expression are already in vars.
    let mut saved = String::from("verificable_lhs");
    while vars.contains_key(&saved) {
        saved.push('_');
    }
    Some(Equality {
        expr: eq.span(),
        op: eq.op.span(),
        saved_left: Some(saved),
    })
}

fn collect(expr: &Expr, vars: &Bindings, edits: &mut Vec<Equality>) {
    let Expr::Binary(b) = inner(expr) else { return };
    match b.op {
        BinOp::And(_) | BinOp::Or(_) => {
            collect(&b.left, vars, edits);
            collect(&b.right, vars, edits);
        }
        BinOp::Eq(_) if comparison(&b.left, vars) && boolean(&b.right, vars) => {
            edits.push(Equality {
                expr: b.span(),
                op: b.op.span(),
                saved_left: None,
            });
        }
        _ => {}
    }
}

/// Call after input validation. Report the equivalent rewrite when this
/// returns `Some`. Traversal is limited to parentheses, `&&` and `||` so that
/// local bindings and previously normalized subexpressions stay untouched.
pub(crate) fn normalize(source: &str) -> syn::Result<Option<String>> {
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
                if let Some(eq) = guarded_remainder(&post, &vars) {
                    edits.push(eq);
                } else {
                    collect(&post.body, &vars, &mut edits);
                }
            }
        }
    }
    if edits.is_empty() {
        return Ok(None);
    }
    // syn::parse_file strips the BOM before computing byte positions.
    let bom = if source.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut out = String::with_capacity(source.len());
    let mut pos = 0;
    for edit in edits {
        let span = edit.expr.byte_range();
        let eq = edit.op.byte_range();
        let bad_range = || syn::Error::new(edit.expr, "invalid boolean equality source span");
        let start = span.start + bom;
        let end = span.end + bom;
        let text = source.get(start..end).ok_or_else(bad_range)?;
        if source.get(eq.start + bom..eq.end + bom) != Some("==")
            || edit.expr.source_text().as_deref() != Some(text)
        {
            return Err(bad_range());
        }
        let lhs = source.get(start..eq.start + bom).ok_or_else(bad_range)?;
        let rhs = source
            .get(eq.end + bom..end)
            .ok_or_else(bad_range)?
            .trim_start();
        out.push_str(source.get(pos..start).ok_or_else(bad_range)?);
        // Negating a Bool directly can emit Lean's Prop-valued `ok (¬ b)`.
        if let Some(saved) = edit.saved_left {
            // Read L first, then evaluate R once with its checked operation
            // still inside the original short circuit. Only the saved Bool
            // is used in the two mutually exclusive arms.
            out.push_str(&format!(
                "({{ let {saved} = {lhs}; if {rhs} {{ {saved} }} \
                 else if {saved} {{ false }} else {{ true }} }})"
            ));
        } else {
            out.push_str(&format!(
                "(if {lhs}{{ {rhs} }} else if {rhs} {{ false }} else {{ true }})"
            ));
        }
        pos = end;
    }
    out.push_str(&source[pos..]);
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn changes_only_the_two_boolean_equalities_and_is_idempotent() {
        let post = "#[hax_lib::ensures(|s| s >= 0xFFFF_FFFD && \
                    (s < 0xFFFF_FFFE) == flag && (s < 0xFFFF_FFFF) == (flag || n > 0))]";
        let function = "fn seq(flag: bool, n: u32) -> u32 { if flag { 0xFFFF_FFFD } \
                        else if n != 0 { 0xFFFF_FFFE } else { 0xFFFF_FFFF } }";
        let src = format!("{post}\n{function}");
        let changed = normalize(&src).unwrap().unwrap();
        assert_eq!(
            changed,
            format!(
                "#[hax_lib::ensures(|s| s >= 0xFFFF_FFFD && \
                 (if (s < 0xFFFF_FFFE) {{ flag }} else if flag {{ false }} else {{ true }}) && \
                 (if (s < 0xFFFF_FFFF) {{ (flag || n > 0) }} \
                 else if (flag || n > 0) {{ false }} else {{ true }}))]\n{function}"
            )
        );
        assert!(normalize(&changed).unwrap().is_none());
    }

    #[test]
    fn accepts_only_matching_unsigned_operands_and_preserves_requires() {
        for ty in ["u8", "u16", "u32", "u64"] {
            for op in ["<", "<=", ">", ">=", "==", "!="] {
                let pre = "#[hax_lib::requires((n < 5) == valid)]";
                let lhs = format!("((r /* 비교 */ {op}\r\n 4{ty}))");
                let rhs = "(!valid || n > 0)";
                let f = format!("pub fn f(n: {ty}, valid: bool) -> {ty} {{ n }}");
                let src = format!("{pre}\n#[hax_lib::ensures(|r| {lhs} == {rhs})]\n{f}");
                let changed = normalize(&src).unwrap().unwrap();
                assert_eq!(
                    changed,
                    format!(
                        "{pre}\n#[hax_lib::ensures(|r| (if {lhs} {{ {rhs} }} else if {rhs} {{ false }} else {{ true }}))]\n{f}"
                    )
                );
                assert!(normalize(&changed).unwrap().is_none());
            }
        }
    }

    #[test]
    fn preserves_a_false_rhs_and_isolates_function_scopes() {
        let known = "#[hax_lib::ensures(|s| (s < 0xFFFF_FFFF) == (flag || n == 0))] fn f(flag: bool, n: u32) -> u32 { 0xFFFF_FFFF }";
        let untouched = "#[hax_lib::ensures(|s| s == (n < 1))] fn g(n: u8) -> bool { n == 0 }";
        let src = format!("{known}\n{untouched}");
        let changed = normalize(&src).unwrap().unwrap();
        assert!(
            changed.contains("(if (s < 0xFFFF_FFFF) { (flag || n == 0) } else if (flag || n == 0) { false } else { true })")
        );
        assert!(changed.ends_with(untouched));
    }

    #[test]
    fn leaves_other_encodings_and_unknown_types_alone() {
        for source in [
            include_str!("../cases/packet.rs"),
            "#[hax_lib::ensures(|r| (r < 2) == (n == 0 || hidden))] fn f(n: u8) -> u8 { n }",
            "#[hax_lib::ensures(|r| (r < 2) == (n != flag))] fn f(n: u8, flag: bool) -> u8 { n }",
            "#[hax_lib::ensures(|r| (r < 2) == flag)] fn f(flag: bool) -> Custom { 1 }",
            "#[hax_lib::ensures(|r| (r < 2) == flag)] fn f(flag: &bool) -> u32 { 1 }",
            "#[hax_lib::ensures(|r| (r < 1) == n)] fn f(n: u8) -> u8 { n }",
            "#[hax_lib::ensures(|r| (r < 1) == flag)] fn f(flag: T) -> u8 { 1 }",
            "#[hax_lib::ensures(|r| (r < 1) == unknown)] fn f(n: u8) -> u8 { n }",
            "#[hax_lib::ensures(|r| (r < 1) == a())] fn f(x: u8) -> u8 { x }",
            "#[hax_lib::ensures(|r| (r < 1) == flag)] fn f(flag: bool, r: u8) -> u8 { r }",
            "#[hax_lib::ensures(|r| (r < 1u32) == flag)] fn f(flag: bool) -> u8 { 1 }",
            "#[hax_lib::ensures(|r| (r < 1) == a)] fn f<bool>(a: bool) -> u8 { 1 }",
            "type u8 = Custom; #[hax_lib::ensures(|r| (r < 1) == a)] fn f(a: bool) -> u8 { 1 }",
            "#[hax_lib::ensures(|r| { let a = 0; (r < 1) == a })] fn f(a: bool) -> u8 { 1 }",
            "#[hax_lib::requires((n < 1) == a)] fn f(n: u8, a: bool) -> bool { (n < 1) == a }",
        ] {
            assert!(normalize(source).unwrap().is_none(), "{source}");
        }
    }

    #[test]
    fn preserves_surrounding_source_and_short_circuit_scope() {
        let prefix = "\u{feff}// 예시 (x < 0) == y\r\n#[hax_lib::ensures(|out| a || ";
        let suffix = ")]\r\nfn f(a: bool, n: u16) -> u16 { n }\n#[cfg(test)] mod tests {}";
        let src = format!("{prefix}(out < n) /* == */ == (!a && n > 1u16){suffix}");
        let changed = normalize(&src).unwrap().unwrap();
        assert!(changed.starts_with(prefix) && changed.ends_with(suffix));
        assert!(
            changed.contains("(if (out < n) /* == */ { (!a && n > 1u16) } else if (!a && n > 1u16) { false } else { true })")
        );
        assert!(normalize(&changed).unwrap().is_none());
    }

    #[test]
    fn saves_the_result_before_the_single_guarded_remainder_without_capturing_names() {
        for ty in ["u8", "u16", "u32", "u64"] {
            let prefix = "\u{feff}// y ≥ 0\r\n#[hax_lib::requires(y < 8)]\r\n\
                          #[hax_lib::ensures(|verificable_lhs| (";
            let lhs = "(verificable_lhs) // ==\r\n";
            let rhs =
                format!("/* guard */ ((y) == 0x0_{ty} || (verificable_lhs_ % (y)) == 0b1_{ty})");
            let suffix =
                format!("))]\r\nfn f(verificable_lhs_: {ty}, y: {ty}) -> bool {{ y == 0 }}\r\n");
            let source = format!("{prefix}{lhs}== {rhs}{suffix}");
            let changed = normalize(&source).unwrap().unwrap();
            assert_eq!(
                changed,
                format!(
                    "{prefix}({{ let verificable_lhs__ = {lhs}; if {rhs} {{ verificable_lhs__ }} \
                     else if verificable_lhs__ {{ false }} else {{ true }} }}){suffix}"
                )
            );
            assert!(normalize(&changed).unwrap().is_none());
        }
    }

    #[test]
    fn does_not_guess_at_other_guarded_expressions_or_bindings() {
        let source = "#[hax_lib::ensures(|r| r == (y == 0 || x % y == 1))] \
                      fn f(x: u8, y: u8, b: bool) -> bool { b }";
        // Both literals get their width from the operands. The negative
        // cases below must each change a contract we would otherwise accept.
        let normalized = normalize(source).unwrap().unwrap();
        assert!(normalized.contains("if (y == 0 || x % y == 1)"));
        for (from, to) in [
            ("r ==", "b =="),
            ("r ==", "r !="),
            ("r ==", "b && r =="),
            ("|r| r", "|b| b"),
            ("-> bool { b }", "-> u8 { x }"),
            ("x: u8", "x: u16"),
            ("y: u8", "y: bool"),
            ("y ==", "x =="),
            ("y == 0", "y != 0"),
            ("y == 0", "y == 1"),
            ("y == 0", "y == 0u16"),
            ("||", "&&"),
            ("x % y", "x / y"),
            ("x % y", "x % (y + 1)"),
            ("x % y", "hidden % y"),
            ("x % y", "{ let x = y; x % y }"),
            ("x % y", "f(x) % y"),
            ("== 1", "== 1i8"),
            ("== 1", "== 1u16"),
            ("== 1", "== 256"),
            ("== 1", "== 256u8"),
        ] {
            let other = source.replacen(from, to, 1);
            assert!(normalize(&other).unwrap().is_none(), "{other}");
        }
    }
}
