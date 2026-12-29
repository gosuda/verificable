//! Look for an independent, executable rule. A literal on the expected
//! side stays in the regression. It never becomes a constant policy.
mod resolve;
mod scalar;

use super::project::{Module, Package, Project, Target, cfg_test};
use scalar::{Function, binding, fixed, plain, variables};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    BinOp, Expr, ItemFn, Lit, Macro, Pat, ReturnType, Stmt, Token, punctuated::Punctuated,
    spanned::Spanned,
};

pub(super) struct Context<'a> {
    pub project: &'a Project,
    pub package: &'a Package,
    pub target: &'a Target,
    pub module: &'a Module,
}

pub(super) struct Property {
    pub types: Vec<String>,
    pub requires: Option<String>,
    pub check: String,
    pub reason: String,
}

pub(super) enum Decision {
    Convert(Property),
    Suggest(&'static str, &'static str),
    Hold(&'static str),
}

fn text<'a>(source: &'a str, node: &impl Spanned) -> &'a str {
    &source[node.span().byte_range()]
}

fn ident(expr: &Expr) -> Option<String> {
    let Expr::Path(p) = expr else { return None };
    p.path.get_ident().map(ToString::to_string)
}

struct Call<'a> {
    definition: &'a ItemFn,
    function: Function,
    path: String,
    args: Vec<String>,
}

impl Call<'_> {
    fn invoke(&self) -> String {
        let args = (0..self.args.len())
            .map(|i| format!("__verificable_input.{i}"))
            .collect::<Vec<_>>()
            .join(", ");
        format!("{}({args})", self.path)
    }

    fn contract(&self) -> Option<Property> {
        let post = self.function.ensures.as_ref()?;
        Some(Property {
            types: self.function.types.clone(),
            requires: self.function.requires.clone(),
            check: format!(
                "let __verificable_value = {};\n::core::assert!({post});",
                self.invoke()
            ),
            reason: format!(
                "{} has an independent hax_lib::ensures postcondition",
                self.path
            ),
        })
    }

    fn relation(&self, expected: &Expr, op: &str, code: &str, reversed: bool) -> Option<Property> {
        let used = variables(expected)?;
        if used.is_empty() || !used.iter().all(|n| self.args.contains(n)) {
            return None;
        }
        // Only vary named example inputs. Preserve constants and repeated
        // arguments such as f(x, x, 1) rather than assuming independence.
        let mut names = Vec::new();
        let mut types = Vec::new();
        let mut args = Vec::new();
        for (arg, ty) in self.args.iter().zip(&self.function.types) {
            if syn::parse_str::<syn::Ident>(arg).is_ok() {
                let pos = names.iter().position(|n| n == arg).unwrap_or_else(|| {
                    names.push(arg.clone());
                    types.push(ty.clone());
                    names.len() - 1
                });
                args.push(format!("__verificable_input.{pos}"));
            } else {
                args.push(arg.clone());
            }
        }
        if types.is_empty() || (self.function.requires.is_some() && types.len() != self.args.len())
        {
            return None;
        }
        let expected = text(code, expected);
        let condition = if reversed {
            format!("({expected}) {op} __verificable_value")
        } else {
            format!("__verificable_value {op} ({expected})")
        };
        let mut check = format!(
            "let __verificable_value = {}({});\n",
            self.path,
            args.join(", ")
        );
        for (i, name) in names.iter().enumerate() {
            if used.contains(name) {
                check.push_str(&format!("let {name} = __verificable_input.{i};\n"));
            }
        }
        check.push_str(&format!("::core::assert!({condition});"));
        Some(Property {
            types,
            check,
            requires: self.function.requires.clone(),
            reason: format!(
                "explicit assertion relates {} to its input ({op} {expected})",
                self.path
            ),
        })
    }

    fn oracle(&self, other: &Self, op: &str) -> Option<Property> {
        if std::ptr::eq(self.definition, other.definition)
            || self.args != other.args
            || self.function.types != other.function.types
            || self.function.requires.is_some()
            || other.function.requires.is_some()
        {
            return None;
        }
        Some(Property {
            types: self.function.types.clone(),
            requires: None,
            check: format!(
                "::core::assert!({} {op} {});",
                self.invoke(),
                other.invoke()
            ),
            reason: format!(
                "explicit comparison of {} and {} on the same inputs",
                self.path, other.path
            ),
        })
    }
}

#[derive(Default)]
struct Example<'a> {
    fixed: BTreeSet<String>,
    results: BTreeMap<String, Call<'a>>,
}

fn assertion(mac: &Macro) -> Option<(Expr, &'static str, Option<Expr>)> {
    let args = mac
        .parse_body_with(Punctuated::<Expr, Token![,]>::parse_terminated)
        .ok()?;
    let mut args = args.into_iter();
    let first = args.next()?;
    let pair = if mac.path.is_ident("assert") {
        match first {
            Expr::Binary(binary) => {
                let op = match binary.op {
                    BinOp::Eq(_) => "==",
                    BinOp::Ne(_) => "!=",
                    BinOp::Lt(_) => "<",
                    BinOp::Le(_) => "<=",
                    BinOp::Gt(_) => ">",
                    BinOp::Ge(_) => ">=",
                    _ => return None,
                };
                (*binary.left, op, Some(*binary.right))
            }
            Expr::Unary(u) if matches!(u.op, syn::UnOp::Not(_)) => (*u.expr, "!", None),
            _ => (first, "", None),
        }
    } else if mac.path.is_ident("assert_eq") {
        (first, "==", Some(args.next()?))
    } else if mac.path.is_ident("assert_ne") {
        (first, "!=", Some(args.next()?))
    } else {
        return None;
    };
    if let Some(message) = args.next()
        && (!matches!(message, Expr::Lit(l) if matches!(l.lit, Lit::Str(_)))
            || args.next().is_some())
    {
        return None;
    }
    Some(pair)
}

impl<'a> Context<'a> {
    fn code(&self) -> &'a str {
        self.project.files[&self.module.path].code()
    }

    fn call(&self, expr: &Expr, example: &Example<'a>) -> Option<Call<'a>> {
        let Expr::Call(call) = expr else { return None };
        let Expr::Path(path) = call.func.as_ref() else {
            return None;
        };
        if path.qself.is_some() || !path.attrs.is_empty() || !call.attrs.is_empty() {
            return None;
        }
        let (definition, source) = self.resolve(&path.path)?;
        let function = scalar::function(definition, source)?;
        if function.types.len() != call.args.len()
            || !call.args.iter().all(|arg| {
                fixed(arg) || ident(arg).is_some_and(|name| example.fixed.contains(&name))
            })
        {
            return None;
        }
        let path = text(self.code(), path).to_owned();
        let args = call
            .args
            .iter()
            .map(|a| text(self.code(), a).to_owned())
            .collect();
        Some(Call {
            definition,
            function,
            path,
            args,
        })
    }

    fn example(&self, test: &ItemFn) -> Option<Option<Property>> {
        let mut example = Example::default();
        let mut property = None;
        let code = self.code();
        for stmt in &test.block.stmts {
            let mac = match stmt {
                Stmt::Local(local)
                    if local.attrs.is_empty() && local.modifiers.require_empty().is_ok() =>
                {
                    let pat = match &local.pat {
                        Pat::Type(p) if scalar::ty(&p.ty).is_some() => &*p.pat,
                        p => p,
                    };
                    let name = binding(pat)?;
                    let init = local.init.as_ref()?;
                    if init.diverge.is_some()
                        || example.fixed.contains(&name)
                        || example.results.contains_key(&name)
                    {
                        return None;
                    }
                    if fixed(&init.expr) {
                        example.fixed.insert(name);
                    } else {
                        let call = self.call(&init.expr, &example)?;
                        example.results.insert(name, call);
                    }
                    continue;
                }
                Stmt::Macro(m) if m.attrs.is_empty() => &m.mac,
                Stmt::Expr(Expr::Macro(m), _) if m.attrs.is_empty() => &m.mac,
                _ => return None,
            };
            let (left, op, right) = assertion(mac)?;
            let mut operands = Vec::new();
            for expr in std::iter::once(&left).chain(&right) {
                let call = self.call(expr, &example);
                let named = ident(expr).and_then(|n| example.results.get(&n));
                if call.is_none() && named.is_none() && !variables(expr)?.is_subset(&example.fixed)
                {
                    return None;
                }
                operands.push((call, named));
            }
            let calls: Vec<_> = operands
                .iter()
                .map(|(call, named)| call.as_ref().or(*named))
                .collect();
            let first = calls[0];
            let second = calls.get(1).copied().flatten();
            property = property
                .or_else(|| first.and_then(Call::contract))
                .or_else(|| second.and_then(Call::contract))
                .or_else(|| match (first, second) {
                    (Some(a), Some(b)) => a.oracle(b, op),
                    (Some(call), None) => call.relation(right.as_ref()?, op, code, false),
                    (None, Some(call)) => call.relation(&left, op, code, true),
                    _ => None,
                });
        }
        Some(property)
    }

    pub fn decide(&self, test: &ItemFn) -> Decision {
        let body = text(self.code(), &*test.block);
        if body.contains("dst_test!") {
            return Decision::Hold("already uses dst_test!");
        }
        if [
            "thread::",
            "spawn(",
            "TcpStream",
            "TcpListener",
            "UdpSocket",
            "net::",
            "tokio::",
            "reqwest::",
            "mpsc::",
            "Mutex::",
        ]
        .iter()
        .any(|token| body.contains(token))
        {
            return Decision::Suggest(
                "provide a deterministic model or thread input and observer for verificable::dst_test!",
                "threads or network effects require an explicit schedule model",
            );
        }
        if !plain(test)
            || !test.sig.inputs.is_empty()
            || !matches!(test.sig.output, ReturnType::Default)
        {
            return Decision::Hold(
                "only ordinary synchronous #[test] functions returning () are supported",
            );
        }
        for attr in &test.attrs {
            if attr.path().is_ident("ignore") {
                return Decision::Hold("ignored test");
            }
            if attr.path().is_ident("should_panic") {
                return Decision::Hold("should_panic has different failure semantics");
            }
            if !cfg_test(attr)
                && !["test", "doc", "allow", "warn", "deny", "forbid"]
                    .iter()
                    .any(|n| attr.path().is_ident(n))
            {
                return Decision::Hold("conditional or custom test attribute");
            }
        }
        match self.example(test) {
            Some(Some(property)) => Decision::Convert(property),
            Some(None) => Decision::Suggest(
                "supply an independent contract or an explicit input/output relation",
                "a fixed expected value alone does not specify a property",
            ),
            None => Decision::Suggest(
                "isolate a scalar example with a direct call and assertion",
                "unsupported setup, assertion or call. Arbitrary code and hidden assumptions need review",
            ),
        }
    }
}
