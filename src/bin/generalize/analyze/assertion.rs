//! Read only comparisons the example actually asserts. In particular, an
//! alternative or a guard is not a license to test just one branch.
use super::Decision;
use syn::{BinOp, Expr, Lit, Macro, Stmt, Token, punctuated::Punctuated};

const ASSERTION: Decision = Decision::Suggest(
    "use assert!, assert_eq! or assert_ne! with an optional literal message",
    "unsupported assertion macro or arguments",
);

pub(super) const COMPARISON: Decision = Decision::Suggest(
    "compare the call result directly with its named inputs or an independent reference",
    "unsupported comparison. Keep guards and alternative outcomes in the original test",
);

type Comparison = (Expr, &'static str, Option<Expr>);

// Diagnostic only. A few passing and failing examples cannot tell us
// whether an untested input should succeed or what error it should return.
pub(super) fn mixed_outcomes(statements: &[Stmt]) -> bool {
    fn call(expr: &Expr) -> Option<String> {
        let Expr::Call(c) = expr else { return None };
        super::ident(&c.func)
    }

    let mut outcomes = std::collections::BTreeMap::new();
    for stmt in statements {
        let mac = match stmt {
            Stmt::Macro(m) => &m.mac,
            Stmt::Expr(Expr::Macro(m), _) => &m.mac,
            _ => continue,
        };
        if !mac.path.is_ident("assert_eq") {
            continue;
        }
        let Ok(args) = parse(mac) else { continue };
        let [(left, _, Some(right))] = args.as_slice() else {
            continue;
        };
        let (Some(a), Some(b)) = (call(left), call(right)) else {
            continue;
        };
        let outcome = |s: &str| match s {
            "Ok" => Some(true),
            "Err" => Some(false),
            _ => None,
        };
        let (name, ok) = match (outcome(&a), outcome(&b)) {
            (None, Some(ok)) => (a, ok),
            (Some(ok), None) => (b, ok),
            _ => continue,
        };
        if outcomes.insert(name, ok).is_some_and(|prev| prev != ok) {
            return true;
        }
    }
    false
}

fn comparisons(expr: Expr, out: &mut Vec<Comparison>) -> Result<(), Decision> {
    match expr {
        Expr::Paren(p) if p.attrs.is_empty() => comparisons(*p.expr, out)?,
        Expr::Binary(b) if b.attrs.is_empty() => {
            let op = match b.op {
                BinOp::And(_) => {
                    comparisons(*b.left, out)?;
                    return comparisons(*b.right, out);
                }
                BinOp::Eq(_) => "==",
                BinOp::Ne(_) => "!=",
                BinOp::Lt(_) => "<",
                BinOp::Le(_) => "<=",
                BinOp::Gt(_) => ">",
                BinOp::Ge(_) => ">=",
                _ => return Err(COMPARISON),
            };
            out.push((*b.left, op, Some(*b.right)));
        }
        Expr::Unary(u) if u.attrs.is_empty() && matches!(u.op, syn::UnOp::Not(_)) => {
            out.push((*u.expr, "!", None));
        }
        _ => out.push((expr, "", None)),
    }
    Ok(())
}

pub(super) fn parse(mac: &Macro) -> Result<Vec<Comparison>, Decision> {
    let args = mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        .map_err(|_| ASSERTION)?;
    let mut args = args.into_iter();
    let first = args.next().ok_or(ASSERTION)?;
    let mut out = Vec::new();
    if mac.path.is_ident("assert") {
        comparisons(first, &mut out)?;
    } else if mac.path.is_ident("assert_eq") || mac.path.is_ident("assert_ne") {
        let op = if mac.path.is_ident("assert_eq") {
            "=="
        } else {
            "!="
        };
        out.push((first, op, Some(args.next().ok_or(ASSERTION)?)));
    } else {
        return Err(ASSERTION);
    }
    if let Some(message) = args.next()
        && (!matches!(message, Expr::Lit(l) if l.attrs.is_empty() && matches!(l.lit, Lit::Str(_)))
            || args.next().is_some())
    {
        return Err(ASSERTION);
    }
    Ok(out)
}
