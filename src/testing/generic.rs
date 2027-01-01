//! Test concrete calls. Only the input types used by the generator change.
//! Rust still compiles the original function, its bounds and the call to it.
use super::{TestReport, listing::quote, mentions::Mentions, types::Types};
use crate::{Error, dependencies::sha256};
use std::{
    collections::{HashMap, HashSet},
    fmt::Write as _,
};
use syn::{
    Expr, ExprCall, ExprPath, GenericArgument, GenericParam, Item, Lit, PathArguments, Signature,
    Type,
    spanned::Spanned,
    visit::{self, Visit},
};

fn generic(sig: &Signature) -> bool {
    sig.generics.type_params().next().is_some() || sig.generics.const_params().next().is_some()
}

pub(super) enum Selection<'a> {
    File,
    Named(&'a str),
    Concrete(Call),
}

impl<'a> Selection<'a> {
    pub fn new(selector: Option<&'a str>) -> Result<Self, Error> {
        let Some(text) = selector else {
            return Ok(Self::File);
        };
        if !text.contains('<') {
            return Ok(Self::Named(text));
        }
        crate::check_source_limits(text)?;
        let path = syn::parse_str::<ExprPath>(text)
            .map_err(|_| Error::Input("expected a concrete call like id::<u8>".into()))?;
        Call::parse(&path).map(Self::Concrete).map_err(Error::Input)
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::File => None,
            Self::Named(name) => Some(name),
            Self::Concrete(call) => Some(&call.name),
        }
    }

    pub fn calls(&self, items: &[Item]) -> Result<Calls, Error> {
        match self {
            Self::File => Ok(discover(items)),
            Self::Named(_) => Ok(Calls::new()),
            Self::Concrete(call) => {
                call.check(items)?;
                Ok(Calls::from([(call.function.clone(), vec![call.clone()])]))
            }
        }
    }

    /// A concrete call may exist in only one of the compared files.
    pub fn behavior_calls(&self, items: &[Item]) -> Result<Calls, Error> {
        if let Self::Concrete(call) = self
            && call.args.is_ok()
            && !items.iter().any(|item| {
                matches!(item, Item::Fn(f) if f.sig.ident == call.function && generic(&f.sig))
            })
        {
            return Ok(Calls::new());
        }
        self.calls(items)
    }
}

pub(super) type Calls = HashMap<String, Vec<Call>>;

/// Direct calls in ordinary top-level functions only. A local item can
/// shadow either the callee or its types. Do not resolve imports, inspect
/// macro tokens, infer omitted types or cross a module boundary.
#[derive(Default)]
struct Direct<'a> {
    paths: Vec<&'a ExprPath>,
    ambiguous: bool,
}

impl<'ast> Visit<'ast> for Direct<'ast> {
    fn visit_item(&mut self, _: &'ast Item) {
        self.ambiguous = true;
    }

    fn visit_attribute(&mut self, attr: &'ast syn::Attribute) {
        self.ambiguous |= attr.path().is_ident("cfg")
            || attr.path().is_ident("cfg_attr")
            || attr.path().is_ident("test");
    }

    fn visit_expr_call(&mut self, expr: &'ast ExprCall) {
        if let Expr::Path(path) = &*expr.func {
            self.paths.push(path);
        }
        visit::visit_expr_call(self, expr);
    }
}

fn discover(items: &[Item]) -> Calls {
    let functions = items.iter().filter_map(|item| match item {
        Item::Fn(f) => Some(f),
        _ => None,
    });
    let generic_names: HashSet<_> = functions
        .clone()
        .filter(|f| generic(&f.sig))
        .map(|f| f.sig.ident.to_string())
        .collect();
    let mut calls = Calls::new();
    if generic_names.is_empty() {
        return calls;
    }
    let mut seen = HashSet::new();
    for f in functions.filter(|f| !generic(&f.sig)) {
        let mut direct = Direct::default();
        direct.visit_item_fn(f);
        if direct.ambiguous {
            continue;
        }
        for path in direct.paths {
            if let Ok(call) = Call::parse(path)
                && generic_names.contains(&call.function)
                && seen.insert(call.name.clone())
            {
                calls.entry(call.function.clone()).or_default().push(call);
            }
        }
    }
    calls
}

/// Never splice a command-line string into Rust. Only the names and literals
/// accepted below can appear in the generated turbofish.
#[derive(Clone)]
pub(super) struct Call {
    function: String,
    pub name: String,
    args: Result<Vec<GenericArgument>, String>,
}

impl Call {
    fn check(&self, items: &[Item]) -> Result<(), Error> {
        self.args
            .as_ref()
            .map_err(|reason| Error::Input(reason.clone()))?;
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
        let names = args.iter().map(argument).collect::<Result<Vec<_>, _>>();
        // A file can contain both supported and unsupported calls. Preserve
        // one unsupported row for the declaration in the latter case. Never
        // feed unvalidated text from the rejected call to the checker.
        let (name, args) = match names {
            Ok(names) => (format!("{function}::<{}>", names.join(", ")), Ok(args)),
            Err(reason) => (
                function.clone(),
                Err(format!(
                    "explicit call on line {}: {reason}",
                    path.span().start().line
                )),
            ),
        };
        Ok(Self {
            function,
            name,
            args,
        })
    }
}

fn argument(arg: &GenericArgument) -> Result<String, String> {
    match arg {
        GenericArgument::Type(ty) => return concrete(ty),
        GenericArgument::Const(Expr::Lit(lit)) if lit.attrs.is_empty() => match &lit.lit {
            Lit::Int(n) => return Ok(n.to_string()),
            Lit::Bool(b) => return Ok(b.value.to_string()),
            _ => {}
        },
        _ => {}
    }
    Err("expected a concrete type or literal const argument, without lifetimes or inference".into())
}

/// Derive a stable selector from a deliberately small Rust grammar. No
/// expressions, attributes, or macro calls can enter through a type.
fn concrete(ty: &Type) -> Result<String, String> {
    let unsupported = "expected a concrete owned type such as u8, Option<u8> or [u8; 4]";
    match ty {
        Type::Paren(p) => concrete(&p.elem),
        Type::Tuple(tuple) if tuple.elems.len() <= 4 => {
            let fields = tuple
                .elems
                .iter()
                .map(concrete)
                .collect::<Result<Vec<_>, _>>()?;
            let comma = if fields.len() == 1 { "," } else { "" };
            Ok(format!("({}{comma})", fields.join(", ")))
        }
        Type::Array(array) => {
            let Expr::Lit(expr) = &array.len else {
                return Err(unsupported.into());
            };
            let Lit::Int(length) = &expr.lit else {
                return Err(unsupported.into());
            };
            if !expr.attrs.is_empty() || !matches!(length.suffix(), "" | "usize") {
                return Err(unsupported.into());
            }
            let length = length.base10_parse::<usize>().map_err(|e| e.to_string())?;
            Ok(format!("[{}; {length}]", concrete(&array.elem)?))
        }
        Type::Path(p)
            if p.qself.is_none()
                && p.path.leading_colon.is_none()
                && p.path.segments.len() == 1 =>
        {
            let segment = &p.path.segments[0];
            let name = &segment.ident;
            match &segment.arguments {
                PathArguments::None => Ok(name.to_string()),
                PathArguments::AngleBracketed(a) if !a.args.is_empty() => {
                    let nested = a
                        .args
                        .iter()
                        .map(|arg| match arg {
                            GenericArgument::Type(ty) => concrete(ty),
                            _ => Err(unsupported.into()),
                        })
                        .collect::<Result<Vec<_>, _>>()?;
                    Ok(format!("{name}<{}>", nested.join(", ")))
                }
                _ => Err(unsupported.into()),
            }
        }
        _ => Err(unsupported.into()),
    }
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
        let args = call.args.as_ref().map_err(String::clone)?;
        let params = sig
            .generics
            .params
            .iter()
            .filter(|p| !matches!(p, GenericParam::Lifetime(_)));
        let count = params.clone().count();
        if count != args.len() {
            return Err(format!(
                "{} expects {count} type or const arguments, got {}",
                sig.ident,
                args.len()
            ));
        }
        for (param, arg) in params.zip(args) {
            let value = argument(arg)?;
            let declaration = &mut bindings.declarations;
            let name = match param {
                GenericParam::Type(p) => {
                    let GenericArgument::Type(ty) = arg else {
                        return Err(format!("{} needs a concrete type, not a const", p.ident));
                    };
                    let names = Mentions::new(value.parse().unwrap_or_default()).names;
                    if names
                        .iter()
                        .any(|n| types.declared.contains(n) || types.imports.contains_key(n))
                        || !types.concrete(ty)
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
        if paths.edits.is_empty() {
            return Ok(None);
        }
        let mut text = quote(ty);
        let base = ty.span().byte_range().start;
        for (range, value) in paths.edits.into_iter().rev() {
            if text.len() + value.len() > crate::guard::MAX_BYTES + range.len() {
                return Err("the instantiated argument type exceeds the source limit".into());
            }
            text.replace_range(range.start - base..range.end - base, value);
        }
        // The signature and the selector can each fit the parser's budget
        // even when embedding the latter in the former would exceed it.
        crate::check_source_limits(&text).map_err(|e| e.to_string())?;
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
pub(super) fn seal(name: &str, choices: &str) -> String {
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
