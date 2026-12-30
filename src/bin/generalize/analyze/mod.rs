//! Look for an independent, executable rule. A literal on the expected
//! side stays in the regression. It never becomes a constant policy.
mod assertion;
mod bytes;
mod effects;
mod resolve;
mod scalar;
mod signature;

use super::project::{Module, Package, Project, Target, cfg_test};
use scalar::{Function, fixed, plain, variables};
use std::collections::{BTreeMap, BTreeSet};
use syn::{Expr, ItemFn, Stmt, spanned::Spanned};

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
    if p.qself.is_some() || !p.attrs.is_empty() {
        return None;
    }
    p.path.get_ident().map(ToString::to_string)
}

#[derive(Clone)]
struct Call<'a> {
    definition: &'a ItemFn,
    function: Function,
    path: String,
    args: Vec<String>,
    outer: Option<String>,
}

struct Inputs {
    names: Vec<String>,
    types: Vec<String>,
    arguments: String,
}

impl Call<'_> {
    fn invoke(&self, args: &str) -> String {
        let call = format!("{}({args})", self.path);
        match &self.outer {
            Some(outer) => format!("{outer}({call})"),
            None => call,
        }
    }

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
        if self.outer.is_some() && (op != "==" || ident(expected).as_ref() != self.args.first()) {
            return None;
        }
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
        let mut check = format!("let __verificable_value = {};\n", self.invoke(&arguments));
        for (i, name) in names.iter().enumerate() {
            if used.contains(name) {
                check.push_str(&format!("let {name} = __verificable_input.{i};\n"));
            }
        }
        check.push_str(&format!("::std::assert!({condition});"));
        let call = self.invoke("...");
        let direction = if reversed {
            format!("{expected} {op} {call}")
        } else {
            format!("{call} {op} {expected}")
        };
        Some(Property {
            types,
            check,
            requires,
            reason: format!("explicit assertion {direction}"),
        })
    }

    fn oracle(&self, other: &Self, op: &str) -> Option<Property> {
        if self.outer.is_some()
            || other.outer.is_some()
            || self.function.types != other.function.types
            || self.function.output != other.function.output
            || self.function.requires.is_some()
            || other.function.requires.is_some()
        {
            return None;
        }
        let Inputs {
            names,
            types,
            arguments,
        } = self.inputs();
        if std::ptr::eq(self.definition, other.definition) {
            // Only a nonidentity permutation of distinct named inputs
            // warrants comparing the same function with itself.
            if op != "==" || self.args == other.args || names.len() != self.args.len() {
                return None;
            }
            let mut reordered = Vec::new();
            for (arg, ty) in other.args.iter().zip(&other.function.types) {
                let pos = names.iter().position(|name| name == arg)?;
                if &types[pos] != ty || reordered.contains(&pos) {
                    return None;
                }
                reordered.push(pos);
            }
            let rhs = reordered
                .into_iter()
                .map(|i| format!("__verificable_input.{i}"))
                .collect::<Vec<_>>()
                .join(", ");
            return Some(Property {
                types,
                requires: None,
                check: format!(
                    "::std::assert!({}({arguments}) == {}({rhs}));",
                    self.path, other.path
                ),
                reason: format!(
                    "explicit assertion {} == {}",
                    self.invoke(&self.args.join(", ")),
                    other.invoke(&other.args.join(", "))
                ),
            });
        }
        if self.args != other.args {
            return None;
        }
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
    bindings: BTreeSet<String>,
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

const SETUP: Decision = Decision::Suggest(
    "isolate the call in a separate test with immutable scalar let bindings",
    "unsupported setup. Mutation, control flow and other statements need review",
);
const CALL: Decision = Decision::Suggest(
    "call a visible scalar function directly with named inputs and literal constants",
    "unsupported or unresolved call. Check the definition, argument types and imports",
);
const FIXED: Decision = Decision::Suggest(
    "keep the fixed assertion and add a relation to the inputs or an independent postcondition",
    "a fixed expected value alone does not specify a property",
);
const NO_RELATION: Decision = Decision::Suggest(
    "compare the result with its own named inputs or an independent reference on those inputs",
    "no independent relation connects a call result to its inputs",
);

fn unsupported(expr: &Expr, fallback: Decision) -> Decision {
    match expr {
        Expr::Call(_) | Expr::MethodCall(_) => CALL,
        _ => fallback,
    }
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
        if let Some(id) = path.path.get_ident()
            && example
                .bindings
                .contains(id.to_string().trim_start_matches("r#"))
        {
            return None;
        }
        let (definition, source) = self.resolve(&path.path)?;
        let function = scalar::function(definition, source)?;
        if function.types.len() != call.args.len() {
            return None;
        }
        let path = text(self.code(), path).to_owned();
        if !call
            .args
            .iter()
            .all(|arg| fixed(arg) || ident(arg).is_some_and(|name| example.fixed.contains(&name)))
        {
            // Follow one exact result edge for decode(encode(x)) == x.
            // Neither function's contract describes the composed call.
            if call.args.len() != 1 || function.requires.is_some() || function.ensures.is_some() {
                return None;
            }
            let arg = &call.args[0];
            let mut inner = match ident(arg) {
                Some(name) => example.results.get(&name)?.clone(),
                None => self.call(arg, example)?,
            };
            if inner.outer.is_some()
                || inner.function.requires.is_some()
                || inner.function.ensures.is_some()
                || inner.function.types.len() != 1
                || inner.function.types[0] != function.output
                || function.types[0] != inner.function.output
                || !example.fixed.contains(&inner.args[0])
            {
                return None;
            }
            inner.outer = Some(path);
            return Some(inner);
        }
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
            outer: None,
        })
    }

    fn bind(&self, local: &syn::Local, example: &mut Example<'a>) -> Result<(), Decision> {
        let (name, init) = scalar::local(local).ok_or(SETUP)?;
        let key = name.trim_start_matches("r#");
        if example.bindings.contains(key) || key == "Ok" {
            return Err(Decision::Hold(
                "shadowed binding. Use distinct input and result names",
            ));
        }
        if fixed(init) {
            example.fixed.insert(name.clone());
        } else if let Some(call) = self.call(init, example) {
            example.results.insert(name.clone(), call);
        } else {
            // A named expected value must depend exclusively on fixed bindings.
            let used = variables(init).ok_or_else(|| unsupported(init, SETUP))?;
            if used.is_empty() || !used.is_subset(&example.fixed) {
                return Err(SETUP);
            }
            example.derived.insert(name.clone(), init.clone());
        }
        example.bindings.insert(key.to_owned());
        Ok(())
    }

    fn operand(&self, expr: &Expr, example: &Example<'a>) -> Result<Option<Call<'a>>, Decision> {
        if let Some(name) = ident(expr)
            && let Some(call) = example.results.get(&name)
        {
            return Ok(Some(call.clone()));
        }
        if let Some(call) = self.call(expr, example) {
            return Ok(Some(call));
        }
        let used = variables(expr).ok_or_else(|| unsupported(expr, assertion::COMPARISON))?;
        if !used.is_subset(&example.fixed) {
            return Err(assertion::COMPARISON);
        }
        Ok(None)
    }

    fn example(&self, statements: &[Stmt]) -> Result<Vec<Property>, Decision> {
        let mut example = Example::default();
        let mut properties = Vec::new();
        let mut missing = NO_RELATION;
        let code = self.code();
        for stmt in statements {
            let mac = match stmt {
                Stmt::Local(local) => {
                    self.bind(local, &mut example)?;
                    continue;
                }
                Stmt::Macro(m) if m.attrs.is_empty() => &m.mac,
                Stmt::Expr(Expr::Macro(m), _) if m.attrs.is_empty() => &m.mac,
                Stmt::Expr(e, _) => return Err(unsupported(e, SETUP)),
                _ => return Err(SETUP),
            };
            let Some(id) = mac.path.get_ident() else {
                return Err(assertion::COMPARISON);
            };
            if self.shadowed_macro(id) {
                return Err(Decision::Hold(
                    "shadowed assertion macro. Check its definition and imports",
                ));
            }
            let assertions = assertion::parse(mac)?;
            let conjunction = assertions.len() > 1;
            for (left, op, right) in assertions {
                let left = example.expand(left);
                let right = right.map(|expr| example.expand(expr));
                let first = self.operand(&left, &example)?;
                let second = right
                    .as_ref()
                    .map(|e| self.operand(e, &example))
                    .transpose()?
                    .flatten();
                let relation = match (&first, &second) {
                    (Some(a), Some(b)) => a.oracle(b, op),
                    (Some(call), None) => right
                        .as_ref()
                        .and_then(|e| call.relation(e, op, code, false)),
                    (None, Some(call)) => call.relation(&left, op, code, true),
                    _ => None,
                };
                // A conjunct could be a guard for the next one. Never
                // promote only the supported part of such an assertion.
                if conjunction && relation.is_none() {
                    return Err(assertion::COMPARISON);
                }
                if first.is_some() && right.as_ref().is_some_and(fixed)
                    || second.is_some() && fixed(&left)
                {
                    missing = FIXED;
                }
                for rule in first
                    .iter()
                    .chain(&second)
                    .filter_map(Call::contract)
                    .chain(relation)
                {
                    if !properties.contains(&rule) {
                        properties.push(rule);
                    }
                }
            }
        }
        if properties.is_empty() {
            Err(missing)
        } else if scalar::PRIMITIVES.iter().any(|ty| !self.unshadowed(ty)) {
            // Generated ranges and copied expressions use primitive paths,
            // e.g. u8::MIN. A local module can redefine those constants.
            Err(Decision::Hold(
                "shadowed or ambiguous scalar type. Check primitive names and glob imports",
            ))
        } else {
            Ok(properties)
        }
    }

    pub fn decide(&self, test: &ItemFn) -> Decision {
        if !plain(test) || !test.sig.inputs.is_empty() || test.sig.constness.is_some() {
            return Decision::Hold(
                "only ordinary synchronous #[test] functions without parameters are supported",
            );
        }
        for attr in &test.attrs {
            if !cfg_test(attr)
                && !["test", "doc", "allow", "warn", "deny", "forbid"]
                    .iter()
                    .any(|n| attr.path().is_ident(n))
            {
                return Decision::Hold("conditional or custom test attribute");
            }
        }
        let statements = match self.statements(test) {
            Ok(statements) => statements,
            Err(decision) => return decision,
        };
        if let Some(decision) = bytes::round_trip(self, statements) {
            return decision;
        }
        match self.example(statements) {
            Ok(rules) => Decision::Convert(rules),
            Err(Decision::Suggest(..)) if assertion::mixed_outcomes(statements) => {
                Decision::Suggest(
                    "keep the examples and supply an independent predicate for success and the expected error",
                    "examples of both Ok and Err do not specify which other inputs should succeed",
                )
            }
            Err(decision) => decision,
        }
    }
}
