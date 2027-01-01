//! Resolve a small, closed set of integer method calls before extraction.
//! The enclosing file must also pass the standalone check in selection.
//! All parameters, the result and every operand have the same primitive
//! type. A receiver needs a type of its own, even when the result is typed.
use super::{binding, simple_name};
use std::collections::HashSet;
use syn::{
    BinOp, Expr, ExprMethodCall, FnArg, ItemFn, Lit, Pat, ReturnType, Stmt, Type, UnOp,
    visit::Visit,
};

// Keep the existing unsigned widths. Only signed bytes enter this fragment,
// so every signed pair, including the extrema, can also be checked in Rust.
const WIDTHS: [&str; 5] = ["u8", "u16", "u32", "u64", "i8"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step {
    Checked(&'static str),
    Ord(&'static str),
}

pub(crate) struct Plan {
    pub width: &'static str,
    pub steps: Vec<Step>,
}

impl Plan {
    pub(crate) fn methods(&self) -> impl Iterator<Item = &'static str> + '_ {
        self.steps.iter().filter_map(|step| match step {
            Step::Checked(_) => None,
            Step::Ord(method) => Some(*method),
        })
    }

    pub(crate) fn lean_width(&self) -> String {
        let mut width = self.width.to_owned();
        width[..1].make_ascii_uppercase();
        width
    }
}

pub(crate) fn method(call: &ExprMethodCall) -> Option<&'static str> {
    if !call.attrs.is_empty() || call.turbofish.is_some() || call.args.len() != 1 {
        return None;
    }
    ["min", "max"].into_iter().find(|name| call.method == *name)
}

pub(crate) fn uses(f: &ItemFn) -> bool {
    struct Methods(bool);

    impl<'ast> Visit<'ast> for Methods {
        fn visit_expr_method_call(&mut self, call: &'ast ExprMethodCall) {
            if call.method == "min" || call.method == "max" {
                self.0 = true;
            } else {
                syn::visit::visit_expr_method_call(self, call);
            }
        }
    }

    let mut methods = Methods(false);
    methods.visit_block(&f.block);
    methods.0
}

fn width(ty: &Type) -> Option<&'static str> {
    let Type::Path(path) = ty else { return None };
    if path.qself.is_some() {
        return None;
    }
    WIDTHS.into_iter().find(|name| path.path.is_ident(*name))
}

fn literal(expr: &Expr, ty: &str, negative: bool) -> Option<bool> {
    let Expr::Lit(lit) = expr else { return None };
    let Lit::Int(n) = &lit.lit else { return None };
    let typed = !n.suffix().is_empty();
    if !lit.attrs.is_empty() || typed && n.suffix() != ty {
        return None;
    }
    let magnitude = n.base10_parse::<u128>().ok()?;
    let signed = ty.starts_with('i');
    let bits = ty[1..].parse::<u32>().ok()?;
    let limit = 1u128 << (bits - u32::from(signed));
    if negative {
        (signed && magnitude <= limit).then_some(typed)
    } else {
        (magnitude < limit).then_some(typed)
    }
}

// Some(false) is an integer expression consisting of unsuffixed literals.
// It can take its type from an operand, but cannot resolve a method itself.
fn operand(expr: &Expr, vars: &HashSet<String>, plan: &mut Plan) -> Option<bool> {
    match expr {
        Expr::Path(_) => vars
            .contains(&simple_name(expr)?.to_string())
            .then_some(true),
        Expr::Lit(_) => literal(expr, plan.width, false),
        Expr::Unary(e) if e.attrs.is_empty() && matches!(e.op, UnOp::Neg(_)) => {
            literal(&e.expr, plan.width, true)
        }
        Expr::Paren(e) if e.attrs.is_empty() => operand(&e.expr, vars, plan),
        Expr::Binary(e) if e.attrs.is_empty() => {
            let op = match e.op {
                BinOp::Add(_) => "Add",
                BinOp::Sub(_) => "Sub",
                BinOp::Mul(_) => "Mul",
                BinOp::Div(_) => "Div",
                BinOp::Rem(_) => "Rem",
                _ => return None,
            };
            let left = operand(&e.left, vars, plan)?;
            let right = operand(&e.right, vars, plan)?;
            plan.steps.push(Step::Checked(op));
            Some(left || right)
        }
        Expr::MethodCall(call) => {
            let name = method(call)?;
            if !operand(&call.receiver, vars, plan)? {
                return None;
            }
            operand(&call.args[0], vars, plan)?;
            plan.steps.push(Step::Ord(name));
            Some(true)
        }
        _ => None,
    }
}

fn typed(f: &ItemFn) -> Option<Plan> {
    let ReturnType::Type(_, result) = &f.sig.output else {
        return None;
    };
    let mut plan = Plan {
        width: width(result)?,
        steps: vec![],
    };
    let mut vars = HashSet::new();
    for arg in &f.sig.inputs {
        let FnArg::Typed(arg) = arg else { return None };
        let Pat::Ident(name) = &*arg.pat else {
            return None;
        };
        if !arg.attrs.is_empty()
            || !binding(&arg.pat)
            || width(&arg.ty)? != plan.width
            || !vars.insert(name.ident.to_string())
        {
            return None;
        }
    }
    let (Stmt::Expr(out, None), locals) = f.block.stmts.split_last()? else {
        return None;
    };
    for stmt in locals {
        let Stmt::Local(local) = stmt else {
            return None;
        };
        let Pat::Ident(name) = &local.pat else {
            return None;
        };
        let init = local.init.as_ref()?;
        if !local.attrs.is_empty()
            || local.modifiers.require_empty().is_err()
            || !binding(&local.pat)
            || init.diverge.is_some()
            || !operand(&init.expr, &vars, &mut plan)?
        {
            return None;
        }
        vars.insert(name.ident.to_string());
    }
    operand(out, &vars, &mut plan)?;
    Some(plan)
}

pub(crate) fn analyze(f: &ItemFn) -> Result<Option<Plan>, crate::Error> {
    if !uses(f) {
        return Ok(None);
    }
    let plan = typed(f).ok_or_else(|| {
        crate::Error::Input(format!(
            "{} uses an unsupported method or operand. Integer min and max need a typed \
             receiver and matching operands of type u8, u16, u32, u64 or i8",
            f.sig.ident
        ))
    })?;
    // The precondition witness search currently supports unsigned integers only.
    if plan.width == "i8"
        && f.attrs.iter().any(|attr| {
            attr.path()
                .segments
                .last()
                .is_some_and(|s| s.ident == "requires")
        })
    {
        return Err(crate::Error::Input(format!(
            "{} uses a precondition on signed integer min or max",
            f.sig.ident
        )));
    }
    Ok(Some(plan))
}
