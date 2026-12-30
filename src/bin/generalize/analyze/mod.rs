//! Look for an independent, executable rule. A literal on the expected
//! side stays in the regression. It never becomes a constant policy.
mod bytes;
mod resolve;
mod scalar;

use super::project::{Module, Package, Project, Target, cfg_test};
use proc_macro2::{TokenStream, TokenTree};
use scalar::{Function, fixed, plain, variables};
use std::collections::{BTreeMap, BTreeSet};
use syn::{
    BinOp, Expr, ItemFn, Lit, Macro, ReturnType, Stmt, Token, punctuated::Punctuated,
    spanned::Spanned,
};

pub(super) struct Context<'a> {
    pub project: &'a Project,
    pub package: &'a Package,
    pub target: &'a Target,
    pub module: &'a Module,
}

#[derive(PartialEq, Eq)]
pub(super) struct Property {
    pub types: Vec<String>,
    pub requires: Option<String>,
    pub check: String,
    pub reason: String,
}

pub(super) enum Decision {
    Convert(Vec<Property>),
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

struct Inputs {
    names: Vec<String>,
    types: Vec<String>,
    arguments: String,
}

impl Call<'_> {
    fn independent_arguments(&self) -> String {
        (0..self.args.len())
            .map(|i| format!("__verificable_input.{i}"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    fn contract(&self) -> Option<Property> {
        let post = self.function.ensures.as_ref()?;
        Some(Property {
            types: self.function.types.clone(),
            requires: self.function.requires.clone(),
            check: format!(
                "let __verificable_value = {}({});\n::std::assert!({post});",
                self.path,
                self.independent_arguments()
            ),
            reason: format!(
                "{} has an independent hax_lib::ensures postcondition",
                self.path
            ),
        })
    }

    fn inputs(&self) -> Inputs {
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
        if names.is_empty() {
            // A separate reference function may specify a rule even when
            // both calls are made with literals, e.g. f(7, 9) == model(7, 9).
            return Inputs {
                names,
                types: self.function.types.clone(),
                arguments: self.independent_arguments(),
            };
        }
        Inputs {
            names,
            types,
            arguments: args.join(", "),
        }
    }

    fn relation(&self, expected: &Expr, op: &str, code: &str, reversed: bool) -> Option<Property> {
        let used = variables(expected)?;
        let Inputs {
            names,
            types,
            arguments,
        } = self.inputs();
        if used.is_empty() || !used.iter().all(|n| names.contains(n)) {
            return None;
        }
        let requires = self.function.requires.as_ref().map(|predicate| {
            if types.len() == self.args.len() {
                return predicate.clone();
            }
            // A precondition sees the full typed call, not the smaller
            // tuple of independent inputs.
            let signature = self.function.types.join(", ");
            format!("{{ let __verificable_input: ({signature},) = ({arguments},); {predicate} }}")
        });
        let expected = text(code, expected);
        let condition = if reversed {
            format!("({expected}) {op} __verificable_value")
        } else {
            format!("__verificable_value {op} ({expected})")
        };
        let mut check = format!("let __verificable_value = {}({arguments});\n", self.path);
        for (i, name) in names.iter().enumerate() {
            if used.contains(name) {
                check.push_str(&format!("let {name} = __verificable_input.{i};\n"));
            }
        }
        check.push_str(&format!("::std::assert!({condition});"));
        let direction = if reversed {
            format!("{expected} {op} {}(...)", self.path)
        } else {
            format!("{}(...) {op} {expected}", self.path)
        };
        Some(Property {
            types,
            check,
            requires,
            reason: format!("explicit assertion {direction}"),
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
        let Inputs {
            types, arguments, ..
        } = self.inputs();
        Some(Property {
            types,
            requires: None,
            check: format!(
                "::std::assert!({}({arguments}) {op} {}({arguments}));",
                self.path, other.path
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
    derived: BTreeMap<String, Expr>,
    results: BTreeMap<String, Call<'a>>,
}

impl Example<'_> {
    fn expand(&self, expr: Expr) -> Expr {
        ident(&expr)
            .and_then(|name| self.derived.get(&name))
            .cloned()
            .unwrap_or(expr)
    }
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

    fn example(&self, test: &ItemFn) -> Option<Vec<Property>> {
        let mut example = Example::default();
        let mut properties = Vec::new();
        let code = self.code();
        for stmt in &test.block.stmts {
            let mac = match stmt {
                Stmt::Local(local) => {
                    let (name, init) = scalar::local(local)?;
                    if example.fixed.contains(&name)
                        || example.derived.contains_key(&name)
                        || example.results.contains_key(&name)
                    {
                        return None;
                    }
                    if fixed(init) {
                        example.fixed.insert(name);
                    } else if let Some(call) = self.call(init, &example) {
                        example.results.insert(name, call);
                    } else {
                        // Preserve the expression from a named expected value
                        // only when it depends exclusively on fixed bindings.
                        let used = variables(init)?;
                        if used.is_empty() || !used.is_subset(&example.fixed) {
                            return None;
                        }
                        example.derived.insert(name, init.clone());
                    }
                    continue;
                }
                Stmt::Macro(m) if m.attrs.is_empty() => &m.mac,
                Stmt::Expr(Expr::Macro(m), _) if m.attrs.is_empty() => &m.mac,
                _ => return None,
            };
            if self.shadowed_macro(mac.path.get_ident()?) {
                return None;
            }
            let (left, op, right) = assertion(mac)?;
            let left = example.expand(left);
            let right = right.map(|expr| example.expand(expr));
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
            let relation = match (first, second) {
                (Some(a), Some(b)) => a.oracle(b, op),
                (Some(call), None) => right
                    .as_ref()
                    .and_then(|e| call.relation(e, op, code, false)),
                (None, Some(call)) => call.relation(&left, op, code, true),
                _ => None,
            };
            for rule in calls
                .into_iter()
                .flatten()
                .filter_map(Call::contract)
                .chain(relation)
            {
                if !properties.contains(&rule) {
                    properties.push(rule);
                }
            }
        }
        Some(properties)
    }

    pub fn effects(&self, test: &ItemFn) -> Option<Decision> {
        scheduling(text(self.code(), &*test.block))
    }

    pub fn decide(&self, test: &ItemFn) -> Decision {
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
        if let Some(property) = bytes::round_trip(self, &test.block.stmts) {
            return Decision::Convert(vec![property]);
        }
        match self.example(test) {
            Some(rules) if !rules.is_empty() => Decision::Convert(rules),
            Some(_) => Decision::Suggest(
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

// Include code inside assertion macros, while ignoring words that occur
// only in comments, string literals or failure messages.
fn scheduling(body: &str) -> Option<Decision> {
    let mut pending = vec![body.parse::<TokenStream>().ok()?];
    while let Some(stream) = pending.pop() {
        let mut tokens = stream.into_iter().peekable();
        while let Some(token) = tokens.next() {
            let id = match token {
                TokenTree::Group(group) => {
                    pending.push(group.stream());
                    continue;
                }
                TokenTree::Ident(id) => id,
                _ => continue,
            };
            let path = matches!(tokens.peek(), Some(TokenTree::Punct(p)) if p.as_char() == ':');
            match id.to_string().as_str() {
                "dst_test" => return Some(Decision::Hold("already uses dst_test!")),
                "thread" | "net" | "tokio" | "reqwest" | "mpsc" if !path => continue,
                "thread" | "net" | "tokio" | "reqwest" | "mpsc" | "spawn" | "Mutex"
                | "TcpStream" | "TcpListener" | "UdpSocket" => {
                    return Some(Decision::Suggest(
                        "provide a deterministic model or thread input and observer for verificable::dst_test!",
                        "threads or network effects require an explicit schedule model",
                    ));
                }
                _ => {}
            }
        }
    }
    None
}
