//! Evaluate source gates against the selected rustc invocation. Unknown
//! predicates and attributes that can rewrite items never enable a proof.
use std::collections::BTreeSet;
use syn::{
    Attribute, Expr, Ident, Lit, LitStr, Meta, Token,
    ext::IdentExt,
    parenthesized,
    parse::{Parse, ParseStream},
    punctuated::Punctuated,
};

type Fact = (String, Option<String>);
pub(super) struct Cfg(BTreeSet<Fact>);

enum Predicate {
    Fact(Fact),
    All(Vec<Self>),
    Any(Vec<Self>),
    Not(Box<Self>),
    Bool(bool),
}

impl Parse for Predicate {
    fn parse(input: ParseStream<'_>) -> syn::Result<Self> {
        if input.peek(syn::LitBool) {
            return Ok(Self::Bool(input.parse::<syn::LitBool>()?.value));
        }
        let name = Ident::parse_any(input)?.unraw().to_string();
        if !input.peek(syn::token::Paren) {
            let value = if input.peek(Token![=]) {
                input.parse::<Token![=]>()?;
                Some(input.parse::<LitStr>()?.value())
            } else {
                None
            };
            return Ok(Self::Fact((name, value)));
        }
        let content;
        parenthesized!(content in input);
        let mut args: Vec<_> = content
            .parse_terminated(Self::parse, Token![,])?
            .into_iter()
            .collect();
        match name.as_str() {
            "all" => Ok(Self::All(args)),
            "any" => Ok(Self::Any(args)),
            "not" if args.len() == 1 => Ok(Self::Not(Box::new(args.remove(0)))),
            _ => Err(input.error("unsupported cfg predicate")),
        }
    }
}

impl Cfg {
    pub fn new(lines: &[String], features: &[String]) -> Option<Self> {
        let mut facts = BTreeSet::new();
        let mut active = BTreeSet::new();
        for line in lines {
            let Predicate::Fact(fact) = syn::parse_str(line).ok()? else {
                return None;
            };
            match fact.0.as_str() {
                "test" | "doctest" => return None,
                "feature" => {
                    active.insert(fact.1.clone()?);
                }
                _ => {}
            }
            facts.insert(fact);
        }
        for key in [
            "target_arch",
            "target_os",
            "target_pointer_width",
            "target_endian",
            "panic",
        ] {
            if facts
                .iter()
                .filter(|(name, value)| name == key && value.is_some())
                .count()
                != 1
            {
                return None;
            }
        }
        (active == features.iter().cloned().collect()).then_some(Self(facts))
    }

    fn matches(&self, p: &Predicate) -> bool {
        match p {
            Predicate::Fact(key) => self.0.contains(key),
            Predicate::All(ps) => ps.iter().all(|p| self.matches(p)),
            Predicate::Any(ps) => ps.iter().any(|p| self.matches(p)),
            Predicate::Not(p) => !self.matches(p),
            Predicate::Bool(b) => *b,
        }
    }

    pub fn gate(&self, attrs: &[Attribute]) -> Gate {
        let mut gate = Gate::default();
        for attr in attrs {
            if self.apply(&attr.meta, false, &mut gate).is_none() {
                gate.unknown = true;
            }
        }
        gate
    }

    fn apply(&self, meta: &Meta, expanded: bool, gate: &mut Gate) -> Option<()> {
        let path = meta.path();
        if path.is_ident("cfg") {
            let predicate = meta
                .require_list()
                .ok()?
                .parse_args_with(|input: ParseStream<'_>| {
                    let p = input.parse::<Predicate>()?;
                    input.parse::<Option<Token![,]>>()?;
                    Ok(p)
                })
                .ok()?;
            gate.excluded |= !self.matches(&predicate);
        } else if path.is_ident("cfg_attr") {
            let (condition, attrs) = meta
                .require_list()
                .ok()?
                .parse_args_with(|input: ParseStream<'_>| {
                    let p = input.parse::<Predicate>()?;
                    input.parse::<Token![,]>()?;
                    Ok((p, Punctuated::<Meta, Token![,]>::parse_terminated(input)?))
                })
                .ok()?;
            if self.matches(&condition) {
                for attr in attrs {
                    self.apply(&attr, true, gate)?;
                }
            }
        } else if path.is_ident("path") {
            let Meta::NameValue(pair) = meta else {
                return None;
            };
            let Expr::Lit(expr) = &pair.value else {
                return None;
            };
            let Lit::Str(path) = &expr.lit else {
                return None;
            };
            if gate.path.replace(path.value()).is_some() {
                return None;
            }
        } else if path.is_ident("test") || path.is_ident("bench") {
            gate.excluded = true;
        } else if lint(meta) {
            // These attributes cannot add or replace a function.
        } else if expanded {
            // Never erase a conditionally introduced contract or transform.
            return None;
        } else if path.is_ident("derive") {
            gate.derive = true;
            let derives = meta
                .require_list()
                .ok()?
                .parse_args_with(Punctuated::<Ident, Token![,]>::parse_terminated)
                .ok()?;
            if derives.iter().any(|id| {
                !matches!(
                    id.to_string().as_str(),
                    "Clone"
                        | "Copy"
                        | "Debug"
                        | "PartialEq"
                        | "Eq"
                        | "PartialOrd"
                        | "Ord"
                        | "Hash"
                        | "Default"
                )
            }) {
                return None;
            }
        } else if !matches!(
            path.get_ident().map(ToString::to_string).as_deref(),
            Some(
                "inline"
                    | "must_use"
                    | "deprecated"
                    | "repr"
                    | "non_exhaustive"
                    | "cold"
                    | "track_caller"
                    | "no_std"
                    | "no_main"
                    | "unsafe"
                    | "no_mangle"
                    | "export_name"
                    | "link"
                    | "link_name"
                    | "target_feature"
                    | "macro_export"
                    | "macro_use"
                    | "automatically_derived"
            )
        ) && !(path.leading_colon.is_none()
            && path.segments.len() == 2
            && path.segments[0].ident == "hax_lib"
            && matches!(
                path.segments[1].ident.to_string().as_str(),
                "requires" | "ensures" | "attributes"
            ))
        {
            return None;
        }
        Some(())
    }
}

pub(super) fn lint(meta: &Meta) -> bool {
    matches!(
        meta.path().get_ident().map(ToString::to_string).as_deref(),
        Some("allow" | "warn" | "deny" | "forbid" | "expect" | "doc")
    )
}

#[derive(Default)]
pub(super) struct Gate {
    pub excluded: bool,
    pub unknown: bool,
    pub path: Option<String>,
    pub derive: bool,
}
