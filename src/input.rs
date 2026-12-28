//! A small, explicit input language. Cargo sees the original file unchanged.
use crate::Error;
use syn::{BinOp, Block, Expr, FnArg, Item, Lit, Pat, ReturnType, Stmt, Type, UnOp};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub name: String,
    pub arity: usize,
    pub requires: bool,
}

fn plain_name(ident: &syn::Ident) -> bool {
    let text = ident.to_string();
    text.starts_with(|c: char| c.is_ascii_lowercase())
        && text
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn binding(pattern: &Pat) -> bool {
    matches!(pattern, Pat::Ident(id) if id.attrs.is_empty()
        && id.by_ref.is_none() && id.mutability.is_none()
        && id.subpat.is_none() && plain_name(&id.ident))
}

fn scalar(ty: &Type) -> bool {
    matches!(ty, Type::Path(p) if p.qself.is_none()
        && ["u8", "u16", "u32", "u64", "bool"].iter().any(|s| p.path.is_ident(s)))
}

fn body(block: &Block) -> bool {
    let Some((Stmt::Expr(out, None), statements)) = block.stmts.split_last() else {
        return false;
    };
    expression(out) && statements.iter().all(|stmt| {
        matches!(stmt, Stmt::Local(local) if local.attrs.is_empty() && local.modifiers.require_empty().is_ok() && binding(&local.pat)
            && local.init.as_ref().is_some_and(|init| init.diverge.is_none() && expression(&init.expr)))
    })
}

fn expression(expr: &Expr) -> bool {
    match expr {
        Expr::Path(e) => {
            e.attrs.is_empty() && e.qself.is_none() && e.path.get_ident().is_some_and(plain_name)
        }
        Expr::Lit(e) => e.attrs.is_empty() && matches!(e.lit, Lit::Bool(_) | Lit::Int(_)),
        Expr::Paren(e) => e.attrs.is_empty() && expression(&e.expr),
        Expr::Unary(e) => e.attrs.is_empty() && matches!(e.op, UnOp::Not(_)) && expression(&e.expr),
        Expr::Binary(e) => {
            e.attrs.is_empty()
                && matches!(
                    e.op,
                    BinOp::Add(_)
                        | BinOp::Sub(_)
                        | BinOp::Mul(_)
                        | BinOp::Div(_)
                        | BinOp::Rem(_)
                        | BinOp::Eq(_)
                        | BinOp::Ne(_)
                        | BinOp::Lt(_)
                        | BinOp::Le(_)
                        | BinOp::Gt(_)
                        | BinOp::Ge(_)
                        | BinOp::And(_)
                        | BinOp::Or(_)
                )
                && expression(&e.left)
                && expression(&e.right)
        }
        Expr::Block(e) => e.attrs.is_empty() && e.label.is_none() && body(&e.block),
        Expr::If(e) => {
            e.attrs.is_empty()
                && expression(&e.cond)
                && body(&e.then_branch)
                && e.else_branch
                    .as_ref()
                    .is_some_and(|(_, branch)| expression(branch))
        }
        _ => false,
    }
}

pub(crate) fn parse(source: &str) -> Result<Vec<Target>, Error> {
    let file = syn::parse_file(source)?;
    if file.shebang.is_some() || !file.attrs.is_empty() || file.items.is_empty() {
        return Err(Error::Input(
            "expected one or more standalone functions and no crate attributes".into(),
        ));
    }
    let mut targets = Vec::new();
    for item in file.items {
        let Item::Fn(f) = item else {
            return Err(Error::Input("only free functions are supported".into()));
        };
        f.modifiers.require_empty()?;
        let sig = &f.sig;
        let name = sig.ident.to_string();
        if !plain_name(&sig.ident) || sig.constness.is_some() || sig.asyncness.is_some()
            || !matches!(sig.safety, syn::Safety::Default) || sig.abi.is_some() || sig.variadic.is_some()
            || !sig.generics.params.is_empty() || sig.generics.where_clause.is_some()
            || sig.inputs.is_empty() || !sig.inputs.iter().all(|arg| {
                matches!(arg, FnArg::Typed(p) if p.attrs.is_empty() && binding(&p.pat) && scalar(&p.ty))
            })
            || !matches!(&sig.output, ReturnType::Type(_, ty) if scalar(ty))
            || !body(&f.block)
        {
            return Err(Error::Input(format!("{name} uses an unsupported signature or expression")));
        }
        if targets.iter().any(|t: &Target| t.name == name) {
            return Err(Error::Input(format!("duplicate function {name}")));
        }
        let mut requires = false;
        let mut ensures = false;
        for attr in f.attrs {
            let path = attr.path();
            if path.is_ident("doc")
                && matches!(&attr.meta, syn::Meta::NameValue(x)
                if matches!(&x.value, Expr::Lit(l) if matches!(l.lit, Lit::Str(_))))
            {
                continue;
            }
            if path.leading_colon.is_some()
                || path.segments.len() != 2
                || path.segments[0].ident != "hax_lib"
            {
                return Err(Error::Input(format!("{name} has an unsupported attribute")));
            }
            match path.segments[1].ident.to_string().as_str() {
                "requires" if !requires && expression(&attr.parse_args()?) => requires = true,
                "ensures" if !ensures => {
                    let post: syn::ExprClosure = attr.parse_args()?;
                    if !post.attrs.is_empty()
                        || post.asyncness.is_some()
                        || post.constness.is_some()
                        || post.capture.is_some()
                        || post.lifetimes.is_some()
                        || post.modifiers.require_empty().is_err()
                        || post.inputs.len() != 1
                        || !binding(&post.inputs[0])
                        || !matches!(post.output, ReturnType::Default)
                        || !expression(&post.body)
                    {
                        return Err(Error::Input(format!(
                            "{name} needs a scalar postcondition |result| expression"
                        )));
                    }
                    ensures = true;
                }
                _ => {
                    return Err(Error::Input(format!(
                        "{name} has a duplicate or unsupported contract"
                    )));
                }
            }
        }
        if !ensures {
            return Err(Error::Input(format!(
                "{name} needs #[hax_lib::ensures(|result| ...)]"
            )));
        }
        targets.push(Target {
            name,
            arity: sig.inputs.len(),
            requires,
        });
    }
    Ok(targets)
}
