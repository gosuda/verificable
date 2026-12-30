//! Restrict both the callable body and the contract to expressions on
//! unshadowed primitives. Normalized shapes are for rejecting copies only.
//! The original Rust expressions, including evaluation order, run in PBT.
use syn::{BinOp, Block, Expr, Lit, Pat, Stmt, Type, UnOp};

pub(super) fn is_scalar(name: &str) -> bool {
    matches!(
        name,
        "bool" | "u8" | "u16" | "u32" | "u64" | "i8" | "i16" | "i32" | "i64"
    )
}

pub(super) fn primitive(ty: &Type) -> Option<String> {
    let Type::Path(path) = ty else { return None };
    let name = path.path.get_ident()?.to_string();
    (path.qself.is_none() && is_scalar(&name)).then_some(name)
}

pub(super) fn binding(pat: &Pat) -> Option<String> {
    let Pat::Ident(id) = pat else { return None };
    let name = id.ident.to_string();
    (id.attrs.is_empty()
        && id.by_ref.is_none()
        && id.mutability.is_none()
        && id.subpat.is_none()
        && name.is_ascii()
        && !name.starts_with("r#"))
    .then_some(name)
}

pub(super) fn value(block: &Block) -> Option<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(e, None)] => Some(e),
        _ => None,
    }
}

pub(super) fn ungroup(mut expr: &Expr) -> &Expr {
    while let Expr::Paren(p) = expr
        && p.attrs.is_empty()
    {
        expr = &p.expr;
    }
    expr
}

pub(super) fn ident(expr: &Expr) -> Option<String> {
    let Expr::Path(path) = ungroup(expr) else {
        return None;
    };
    if !path.attrs.is_empty() || path.qself.is_some() {
        return None;
    }
    Some(path.path.get_ident()?.to_string())
}

pub(super) fn comparison(op: &BinOp) -> Option<&'static str> {
    Some(match op {
        BinOp::Eq(_) => "==",
        BinOp::Ne(_) => "!=",
        BinOp::Lt(_) => "<",
        BinOp::Le(_) => "<=",
        BinOp::Gt(_) => ">",
        BinOp::Ge(_) => ">=",
        _ => return None,
    })
}

pub(super) fn independent(expr: &Expr, params: &[String], result: &str, body: &str) -> bool {
    let Expr::Binary(b) = ungroup(expr) else {
        return false;
    };
    if !b.attrs.is_empty() {
        return false;
    }
    if matches!(b.op, BinOp::And(_) | BinOp::Or(_)) {
        return independent(&b.left, params, result, body)
            && independent(&b.right, params, result, body);
    }
    if comparison(&b.op).is_none() {
        return false;
    }
    let other = if ident(&b.left).as_deref() == Some(result) {
        &b.right
    } else if ident(&b.right).as_deref() == Some(result) {
        &b.left
    } else {
        return false;
    };
    // Reject a whole copied computation even inside a larger expression.
    // An individual argument or literal can still occur within a rule.
    shape(other, params).is_some_and(|expected| {
        expected != body && !(body.contains('(') && expected.contains(body))
    })
}

pub(super) fn shape(expr: &Expr, params: &[String]) -> Option<String> {
    let key = |expr| shape(expr, params);
    Some(match ungroup(expr) {
        Expr::Lit(l) if l.attrs.is_empty() => match &l.lit {
            Lit::Int(i) if i.suffix().is_empty() || is_scalar(i.suffix()) => {
                i.base10_digits().to_owned()
            }
            Lit::Bool(b) => b.value.to_string(),
            _ => return None,
        },
        Expr::Path(p)
            if p.attrs.is_empty() && p.qself.is_none() && p.path.leading_colon.is_none() =>
        {
            let segments = &p.path.segments;
            if segments.len() == 2
                && segments.iter().all(|s| s.arguments.is_none())
                && is_scalar(&segments[0].ident.to_string())
                && (segments[1].ident == "MAX" || segments[1].ident == "MIN")
            {
                format!("{}::{}", segments[0].ident, segments[1].ident)
            } else {
                let name = ident(expr)?;
                params.contains(&name).then_some(name)?
            }
        }
        Expr::Unary(u) if u.attrs.is_empty() => {
            let op = match u.op {
                UnOp::Neg(_) => "-",
                UnOp::Not(_) => "!",
                _ => return None,
            };
            format!("{op}({})", key(&u.expr)?)
        }
        Expr::Binary(b) if b.attrs.is_empty() => {
            let (mut l, mut r) = (key(&b.left)?, key(&b.right)?);
            let op = match b.op {
                BinOp::Add(_) => "+",
                BinOp::Sub(_) => "-",
                BinOp::Mul(_) => "*",
                BinOp::Div(_) => "/",
                BinOp::Rem(_) => "%",
                BinOp::BitXor(_) => "^",
                BinOp::BitAnd(_) => "&",
                BinOp::BitOr(_) => "|",
                BinOp::Shl(_) => "<<",
                BinOp::Shr(_) => ">>",
                BinOp::And(_) => "&&",
                BinOp::Or(_) => "||",
                _ => comparison(&b.op)?,
            };
            if matches!(op, ">" | ">=")
                || matches!(op, "+" | "*" | "==" | "!=" | "^" | "&" | "|") && l > r
            {
                std::mem::swap(&mut l, &mut r);
            }
            let op = match op {
                ">" => "<",
                ">=" => "<=",
                _ => op,
            };
            format!("({l}{op}{r})")
        }
        Expr::MethodCall(c)
            if c.attrs.is_empty()
                && c.turbofish.is_none()
                && c.args.len() == 1
                && matches!(
                    c.method.to_string().as_str(),
                    "min"
                        | "max"
                        | "saturating_add"
                        | "saturating_sub"
                        | "saturating_mul"
                        | "wrapping_add"
                        | "wrapping_sub"
                        | "wrapping_mul"
                ) =>
        {
            let (mut l, mut r) = (key(&c.receiver)?, key(&c.args[0])?);
            if !matches!(
                c.method.to_string().as_str(),
                "saturating_sub" | "wrapping_sub"
            ) && l > r
            {
                std::mem::swap(&mut l, &mut r);
            }
            format!("{}({l},{r})", c.method)
        }
        Expr::Block(b) if b.attrs.is_empty() && b.label.is_none() => key(value(&b.block)?)?,
        Expr::If(i) if i.attrs.is_empty() => {
            let (_, other) = i.else_branch.as_ref()?;
            format!(
                "if({},{},{})",
                key(&i.cond)?,
                key(value(&i.then_branch)?)?,
                key(other)?
            )
        }
        _ => return None,
    })
}
