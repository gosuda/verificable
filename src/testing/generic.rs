//! Test concrete calls. Only the input types used by the generator change.
//! Rust still compiles the original function, its bounds and the call to it.
use super::{TestReport, listing::quote, types::Types};
use crate::{Error, dependencies::sha256};
use std::{collections::HashMap, fmt::Write as _};
use syn::{
    Expr, ExprPath, GenericArgument, GenericParam, Item, Lit, PathArguments, Signature, Type,
    spanned::Spanned,
    visit::{self, Visit},
};

pub(super) fn generic(sig: &Signature) -> bool {
    sig.generics.type_params().next().is_some() || sig.generics.const_params().next().is_some()
}

/// Never splice a command-line string into Rust. Only the names and literals
/// accepted below can appear in the generated turbofish.
pub(super) struct Call {
    pub function: String,
    pub name: String,
    args: Vec<GenericArgument>,
}

impl Call {
    pub fn check(&self, items: &[Item]) -> Result<(), Error> {
        let mut functions = items.iter().filter_map(|item| match item {
            Item::Fn(f) if f.sig.ident == self.function => Some(&f.sig),
            _ => None,
        });
        let name = &self.function;
        match (functions.next(), functions.next()) {
            (None, _) => Err(Error::Input(format!("no free function named {name}"))),
            (_, Some(_)) => Err(Error::Input(format!("more than one function named {name}"))),
            (Some(sig), None) if !generic(sig) => Err(Error::Input(format!(
                "{name} has no type or const parameters"
            ))),
            _ => Ok(()),
        }
    }

    pub fn requested(selector: Option<&str>) -> Result<Option<Self>, Error> {
        let Some(text) = selector.filter(|s| s.contains('<')) else {
            return Ok(None);
        };
        crate::check_source_limits(text)?;
        let path = syn::parse_str::<ExprPath>(text)
            .map_err(|_| Error::Input("expected a concrete call like id::<u8>".into()))?;
        Self::parse(&path).map(Some).map_err(Error::Input)
    }

    fn parse(path: &ExprPath) -> Result<Self, String> {
        let invalid = "expected a free function with concrete arguments, like id::<u8>";
        if path.qself.is_some()
            || path.path.leading_colon.is_some()
            || path.path.segments.len() != 1
        {
            return Err(invalid.into());
        }
        let segment = &path.path.segments[0];
        let PathArguments::AngleBracketed(arguments) = &segment.arguments else {
            return Err(invalid.into());
        };
        if arguments.colon2_token.is_none() || arguments.args.is_empty() {
            return Err(invalid.into());
        }
        let function = segment.ident.to_string();
        let args: Vec<_> = arguments.args.iter().cloned().collect();
        let names = args.iter().map(argument).collect::<Result<Vec<_>, _>>()?;
        let name = format!("{function}::<{}>", names.join(", "));
        Ok(Self {
            function,
            name,
            args,
        })
    }
}

fn argument(arg: &GenericArgument) -> Result<String, String> {
    match arg {
        GenericArgument::Type(Type::Path(p)) if p.qself.is_none() => {
            if let Some(id) = p.path.get_ident() {
                return Ok(id.to_string());
            }
        }
        GenericArgument::Const(Expr::Lit(lit)) if lit.attrs.is_empty() => match &lit.lit {
            Lit::Int(n) => return Ok(n.to_string()),
            Lit::Bool(b) => return Ok(b.value.to_string()),
            _ => {}
        },
        _ => {}
    }
    Err("expected a concrete type or literal const argument, without lifetimes or inference".into())
}

#[derive(Default)]
pub(super) struct Bindings {
    /// Local aliases keep T::default(), N and typed patterns in contracts in
    /// scope without rewriting arbitrary identifiers in user expressions.
    pub declarations: String,
    names: HashMap<String, String>,
}

impl Bindings {
    pub fn new(sig: &Signature, call: Option<&Call>, types: &Types) -> Result<Self, String> {
        let mut bindings = Self::default();
        let Some(call) = call else {
            if generic(sig) {
                return Err(format!(
                    "generic functions need concrete arguments. Select --function \"{}::<...>\" or test a concrete wrapper",
                    sig.ident
                ));
            }
            return Ok(bindings);
        };
        let params = sig
            .generics
            .params
            .iter()
            .filter(|p| !matches!(p, GenericParam::Lifetime(_)));
        let count = params.clone().count();
        if count != call.args.len() {
            return Err(format!(
                "{} expects {count} type or const arguments, got {}",
                sig.ident,
                call.args.len()
            ));
        }
        for (param, arg) in params.zip(&call.args) {
            let value = argument(arg)?;
            let declaration = &mut bindings.declarations;
            let name = match param {
                GenericParam::Type(p) => {
                    if !matches!(arg, GenericArgument::Type(_)) {
                        return Err(format!("{} needs a concrete type, not a const", p.ident));
                    }
                    if !(types.primitive(&value) && value != "str" || value == "String")
                        || types.declared.contains(&value)
                        || types.imports.contains_key(&value)
                    {
                        return Err(format!(
                            "unsupported concrete type `{value}` for {}. Use a concrete wrapper or testing::cases::Cases for custom inputs",
                            p.ident
                        ));
                    }
                    let _ = writeln!(declaration, "type {} = {value};", p.ident);
                    &p.ident
                }
                GenericParam::Const(p) => {
                    let ty = quote(&p.ty);
                    let valid = match arg {
                        GenericArgument::Const(Expr::Lit(lit)) => match &lit.lit {
                            Lit::Int(n) => {
                                super::generation::Kind::integer(&ty).is_some_and(|k| {
                                    n.base10_parse::<u128>().is_ok_and(|v| v <= k.bounds().hi.1)
                                }) && (n.suffix().is_empty() || n.suffix() == ty)
                            }
                            Lit::Bool(_) => ty == "bool",
                            _ => false,
                        },
                        _ => false,
                    };
                    if !valid {
                        return Err(format!("const {} needs a literal of type {ty}", p.ident));
                    }
                    let _ = writeln!(declaration, "const {}: {ty} = {value};", p.ident);
                    &p.ident
                }
                GenericParam::Lifetime(_) => unreachable!("lifetimes are inferred by Rust"),
            };
            bindings.names.insert(name.to_string(), value);
        }
        Ok(bindings)
    }

    /// Substitute only paths in the parameter types. Leave the user's body,
    /// including nested items, field names and macros, completely untouched.
    pub fn input(&self, ty: &Type) -> Result<Option<Type>, String> {
        if self.names.is_empty() {
            return Ok(None);
        }
        let mut paths = Paths {
            bindings: self,
            edits: Vec::new(),
        };
        paths.visit_type(ty);
        let mut text = quote(ty);
        let base = ty.span().byte_range().start;
        for (range, value) in paths.edits.into_iter().rev() {
            text.replace_range(range.start - base..range.end - base, value);
        }
        syn::parse_str(&text)
            .map(Some)
            .map_err(|e| format!("cannot instantiate the argument type: {e}"))
    }
}

struct Paths<'a> {
    bindings: &'a Bindings,
    edits: Vec<(std::ops::Range<usize>, &'a str)>,
}

impl<'ast> Visit<'ast> for Paths<'_> {
    fn visit_path(&mut self, path: &'ast syn::Path) {
        if let Some(id) = path.get_ident()
            && let Some(value) = self.bindings.names.get(&id.to_string())
        {
            self.edits.push((id.span().byte_range(), value));
        } else {
            visit::visit_path(self, path);
        }
    }
}

// A bare v1 token identifies choices, not a type. Bind the new targets to
// the canonical call while keeping old recordings and the runner unchanged.
fn seal(name: &str, choices: &str) -> String {
    let digest = sha256(format!("{name}\0{choices}").as_bytes());
    format!("g1-{digest}-{choices}")
}

pub(super) fn finish(report: &mut TestReport) {
    // Do not copy rustc's diagnostic (it can include paths or user code)
    // into machine-readable results. Keep the original tool failure.
    if let [target] = &mut report.targets[..]
        && target.name.contains("::<")
        && let Some(Error::Tool {
            stage: "test-build",
            diagnostic,
            ..
        }) = &report.error
        && let Some(code) = ["E0277", "E0271"]
            .iter()
            .find(|code| diagnostic.contains(&format!("error[{code}]")))
    {
        target.reason = Some(format!(
            "Rust rejected a trait bound ({code}). Check the type arguments and where clause for this call"
        ));
    }
    for target in &mut report.targets {
        if target.name.contains("::<")
            && let Some(failure) = &mut target.failure
        {
            failure.replay = seal(&target.name, &failure.replay);
        }
    }
}

pub(super) fn choices<'a>(name: &str, token: &'a str) -> Result<&'a str, Error> {
    token
        .strip_prefix("g1-")
        .and_then(|v| v.split_once('-'))
        .map(|(_, choices)| choices)
        .filter(|choices| seal(name, choices) == token)
        .ok_or_else(|| Error::Input(format!("replay needs a token recorded for {name}")))
}
