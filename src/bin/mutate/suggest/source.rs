//! Read an explicit predicate, never an expected value from the original
//! return. The PBT subject and the proposed unit test share that predicate.
mod assertion;
mod scalar;

use super::{Check, incomplete, unavailable};
use scalar::{binding, primitive, shape, value};
use serde::Serialize;
use std::{collections::BTreeMap, fmt::Write};
use syn::{Attribute, Expr, FnArg, Item, ItemFn, ReturnType, spanned::Spanned};

#[derive(Serialize)]
pub(super) struct Basis {
    pub kind: &'static str,
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub expression: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub requires: Option<String>,
}

pub(super) struct Rule {
    pub name: String,
    pub basis: Basis,
    pub property: String,
    result: String,
    args: Vec<(String, String)>,
    start: usize,
    trailing: usize,
}

struct Predicate {
    kind: &'static str,
    span: proc_macro2::Span,
    result: String,
    property: String,
}

fn text(source: &str, span: proc_macro2::Span) -> Option<String> {
    let expression = source.get(span.byte_range())?;
    // Keep unrelated comments and diagnostics out of a shareable report.
    (expression.len() <= 512
        && expression.is_ascii()
        && !expression.contains("//")
        && !expression.contains("/*")
        && expression
            .bytes()
            .all(|b| b.is_ascii_graphic() || b.is_ascii_whitespace()))
    .then(|| expression.split_whitespace().collect::<Vec<_>>().join(" "))
}

fn hax(attr: &Attribute, name: &str) -> bool {
    let path = attr.path();
    path.leading_colon.is_none()
        && path.segments.len() == 2
        && path.segments[0].ident == "hax_lib"
        && path.segments[1].ident == name
        && path.segments.iter().all(|s| s.arguments.is_none())
}

fn ordinary(attr: &Attribute) -> bool {
    [
        "allow",
        "deny",
        "forbid",
        "warn",
        "doc",
        "inline",
        "must_use",
        "cold",
        "test",
        "ignore",
        "should_panic",
    ]
    .iter()
    .any(|name| attr.path().is_ident(name))
        || attr.path().is_ident("cfg")
            && attr.parse_args::<syn::Ident>().is_ok_and(|id| id == "test")
}

// A type alias can turn arithmetic into a call to a user implementation.
// Item macros and imports can also replace the apparent assertion.
fn clear(items: &[Item]) -> bool {
    items.iter().all(|item| match item {
        Item::Fn(f) => f
            .attrs
            .iter()
            .all(|a| ordinary(a) || hax(a, "requires") || hax(a, "ensures")),
        Item::Mod(m) => {
            m.attrs.iter().all(ordinary)
                && !matches!(m.ident.to_string().as_str(), "hax_lib" | "core")
                && !scalar::is_scalar(&m.ident.to_string())
        }
        _ => false,
    })
}

fn signature(f: &ItemFn) -> Option<Vec<(String, String)>> {
    let sig = &f.sig;
    if !matches!(sig.safety, syn::Safety::Default)
        || sig.constness.is_some()
        || sig.asyncness.is_some()
        || sig.abi.is_some()
        || sig.variadic.is_some()
        || !sig.generics.params.is_empty()
        || sig.generics.where_clause.is_some()
        || f.modifiers.require_empty().is_err()
        || !(1..=4).contains(&sig.inputs.len())
    {
        return None;
    }
    let ReturnType::Type(_, ty) = &sig.output else {
        return None;
    };
    primitive(ty)?;
    sig.inputs
        .iter()
        .map(|input| {
            let FnArg::Typed(arg) = input else {
                return None;
            };
            if !arg.attrs.is_empty() {
                return None;
            }
            Some((binding(&arg.pat)?, primitive(&arg.ty)?))
        })
        .collect()
}

fn contract(source: &str, attr: &Attribute, params: &[String], body: &str) -> Option<Predicate> {
    let post = attr.parse_args::<syn::ExprClosure>().ok()?;
    if post.inputs.len() != 1
        || post.asyncness.is_some()
        || post.capture.is_some()
        || !matches!(post.output, ReturnType::Default)
    {
        return None;
    }
    let result = binding(&post.inputs[0])?;
    if params.contains(&result) || !scalar::independent(&post.body, params, &result, body) {
        return None;
    }
    Some(Predicate {
        kind: "hax_lib::ensures",
        span: attr.span(),
        result,
        property: text(source, post.body.span())?,
    })
}

pub(super) fn extract(source: &str, file: &str, name: &str) -> Check<Rule> {
    let unsupported =
        unavailable("Expected a pure, single-expression scalar function at the library root.");
    let ast = syn::parse_str::<syn::File>(source).map_err(|_| unsupported)?;
    let mut definitions = ast.items.iter().filter_map(|item| match item {
        Item::Fn(f) if f.sig.ident == name => Some(f),
        _ => None,
    });
    let function = definitions
        .next()
        .filter(|_| definitions.next().is_none())
        .ok_or(unsupported)?;
    if !clear(&ast.items) || !name.is_ascii() || name.starts_with("r#") {
        return Err(unavailable(
            "Imports, macros or other declarations prevent unambiguous scalar and assertion resolution.",
        ));
    }
    let args = signature(function).ok_or(unsupported)?;
    let params: Vec<_> = args.iter().map(|(name, _)| name.clone()).collect();
    let body = shape(value(&function.block).ok_or(unsupported)?, &params).ok_or(unsupported)?;
    let mut requires = None;
    let mut post = None;
    for attr in &function.attrs {
        if hax(attr, "requires") && requires.is_none() {
            let invalid = unavailable("Could not preserve the full hax_lib::requires expression.");
            let expr = attr.parse_args::<Expr>().map_err(|_| invalid)?;
            shape(&expr, &params).ok_or(invalid)?;
            requires = Some(text(source, expr.span()).ok_or(invalid)?);
        } else if hax(attr, "ensures") && post.is_none() {
            post = Some(contract(source, attr, &params, &body).ok_or_else(|| unavailable(
                "Expected an independent hax_lib::ensures comparison. Calls and copies of the implementation are excluded."
            ))?);
        } else if !ordinary(attr) {
            return Err(unavailable("Duplicate or unsupported contract attributes."));
        }
    }
    let rule = post.or_else(|| assertion::find(&ast.items, name, &params, &body))
        .ok_or_else(|| unavailable("No independent postcondition or explicit result-to-input comparison. Fixed examples, repeated calls and copied implementations supply no rule."))?;
    let at = rule.span.start();
    Ok(Rule {
        name: name.into(),
        basis: Basis {
            kind: rule.kind,
            file: file.into(),
            line: at.line,
            column: at.column + 1,
            expression: text(source, rule.span).ok_or_else(|| {
                unavailable("The source predicate cannot be shown unambiguously.")
            })?,
            requires,
        },
        property: rule.property,
        result: rule.result,
        args,
        // Discovery binds the edit inside this function. The prefix and
        // suffix stay fixed even when the replacement changes its length.
        start: function.sig.fn_token.span.byte_range().start,
        trailing: source.len() - function.block.span().byte_range().end,
    })
}

impl Rule {
    pub fn subject(&self, source: &str) -> Check<String> {
        let end = source.len().saturating_sub(self.trailing);
        let function = source
            .get(self.start..end)
            .ok_or_else(|| incomplete("The function span changed."))?;
        let requires = self
            .basis
            .requires
            .as_ref()
            .map_or_else(String::new, |r| format!("#[hax_lib::requires({r})]\n"));
        Ok(format!(
            "{requires}#[hax_lib::ensures(|{}| {})]\npub {function}\n",
            self.result, self.property
        ))
    }

    pub fn regression(&self, name: &str, input: &BTreeMap<String, String>) -> Check<String> {
        let invalid = incomplete("PBT did not return a complete scalar input.");
        if self.args.len() != input.len() {
            return Err(invalid);
        }
        let mut code = format!("#[test]\nfn {name}() {{\n");
        let mut args = Vec::new();
        for (param, ty) in &self.args {
            let raw = input.get(param).ok_or(invalid)?;
            let literal = if ty == "bool" {
                raw.parse::<bool>().map_err(|_| invalid)?.to_string()
            } else {
                let n = raw.parse::<i128>().map_err(|_| invalid)?;
                format!("{n}{ty}")
            };
            writeln!(code, "    let {param} = {literal};").unwrap();
            args.push(param.as_str());
        }
        if let Some(guard) = &self.basis.requires {
            writeln!(code, "    ::core::assert!({guard});").unwrap();
        }
        let function = &self.name;
        let result = &self.result;
        writeln!(
            code,
            "    let {result} = crate::{function}({});",
            args.join(", ")
        )
        .unwrap();
        writeln!(
            code,
            "    ::core::assert!({}, \"{function} returned {{:?}}\", {result});",
            self.property
        )
        .unwrap();
        code.push_str("}\n");
        Ok(code)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keep_the_full_domain_and_follow_argument_positions_in_a_nested_unit_test() {
        let source = r#"#[hax_lib::requires(limit > 0)]
pub fn cap(limit: u16, request: u16) -> u16 { request.min(limit) }
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bound() {
        let paid: u16 = 10;
        let wanted = 12;
        assert!(paid >= cap(paid, wanted));
    }
}"#;
        let rule = extract(source, "src/lib.rs", "cap").unwrap();
        assert_eq!(rule.property, "limit >= result");
        assert_eq!(rule.basis.line, 10);
        assert_eq!(rule.basis.requires.as_deref(), Some("limit > 0"));
        let edited = source.replace("request.min(limit)", "1");
        let subject = rule.subject(&edited).unwrap();
        assert!(subject.contains("#[hax_lib::requires(limit > 0)]"));
        assert!(subject.contains("#[hax_lib::ensures(|result| limit >= result)]"));
        assert!(subject.ends_with("-> u16 { 1 }\n"));
        assert!(!subject.contains("mod tests"));
    }

    #[test]
    fn reject_copied_postconditions_repeated_calls_and_unpreserved_guards() {
        for (contract, body) in [
            ("ensures(|r| r == (x + 1))", "x + 1"),
            ("ensures(|r| (1u8 + x) == r)", "x + 1"),
            ("ensures(|r| r == x.min(1))", "(x).min(1u8)"),
            ("ensures(|r| r == x.min(1))", "1u8.min(x)"),
            ("ensures(|r| r == x.min(1) + 0)", "x.min(1)"),
            ("ensures(|r| r == cap(x))", "x.min(1)"),
            ("ensures(|r| r == x)", "{ (x) }"),
            ("ensures(|x| x <= x)", "x + 1"),
            ("ensures(|r| r <= x)", "effect(x)"),
            ("requires(admit(x))", "x + 1"),
        ] {
            let source = format!(
                "#[hax_lib::{contract}]\nfn cap(x: u8) -> u8 {{ {body} }}
                #[test] fn example() {{ let x = 2; assert!(cap(x) <= x); }}"
            );
            assert!(
                matches!(extract(&source, "src/lib.rs", "cap"), Err(d) if d.status == "unavailable"),
                "{source}"
            );
        }
        let equivalent = "#[hax_lib::ensures(|r| r == (1 >= x))]
            fn cap(x: u8) -> bool { x <= 1 }";
        assert!(extract(equivalent, "src/lib.rs", "cap").is_err());
    }

    #[test]
    fn do_not_extract_only_one_branch_or_infer_an_input_from_a_constant() {
        for example in [
            "assert!(cap(x) <= x || x == 2);",
            "assert!(x == 2 && cap(x) <= x);",
            "assert_eq!(cap(x), cap(x));",
            "let x = 4; assert!(cap(x) <= x);",
            "let limit = 1; assert!(cap(x) <= limit);",
            "let actual = other(x); assert!(actual <= x);",
            "assert!(cap(2) <= x);",
            "return; assert!(cap(x) <= x);",
            "assert!(cap(x) <= x); fn cap(x: u8) -> u8 { x }",
            "assert!(cap(x) <= x); use crate::other::cap;",
        ] {
            let source = format!(
                "fn cap(x: u8) -> u8 {{ x.min(1) }}
                #[test] fn example() {{ let x = 2; {example} }}"
            );
            assert!(extract(&source, "src/lib.rs", "cap").is_err(), "{example}");
        }
    }

    #[test]
    fn shadowed_names_and_inactive_tests_do_not_supply_evidence() {
        for prefix in [
            "macro_rules! assert { ($e:expr) => {} }",
            "use another::assert;",
            "type u8 = u16;",
            "#[ignore]",
            "#[should_panic]",
            "#[cfg(any())]",
        ] {
            let source = format!(
                "fn cap(x: u8) -> u8 {{ x.min(1) }}
                {prefix} #[test] fn example() {{ let x = 2; assert!(cap(x) <= x); }}"
            );
            assert!(extract(&source, "src/lib.rs", "cap").is_err(), "{prefix}");
        }
    }
}
