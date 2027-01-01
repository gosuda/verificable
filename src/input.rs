//! Validate a small scalar language before preparing a temporary extraction copy.
mod borrow;
pub(crate) mod calls;
pub(crate) mod minmax;
use self::borrow::Access;
use crate::{Error, Mode, Precondition};
pub(crate) use calls::DirectCalls;
use std::borrow::Cow;
use syn::spanned::Spanned;
use syn::{BinOp, Block, Expr, FnArg, Item, Lit, Pat, ReturnType, Stmt, Type, UnOp};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Target {
    pub name: String,
    pub arity: usize,
    /// An additional extracted caller must report all borrowed places.
    pub borrow_observer: bool,
    pub requires: bool,
    pub precondition: Precondition,
    pub scalar_loop: Option<crate::loops::Plan>,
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

/// A single, unqualified value name, without attributes or type arguments.
pub(crate) fn simple_name(expr: &Expr) -> Option<&syn::Ident> {
    let Expr::Path(p) = expr else { return None };
    let id = p.path.get_ident()?;
    (p.attrs.is_empty() && p.qself.is_none() && plain_name(id)).then_some(id)
}

pub(crate) fn scalar(ty: &Type) -> Option<&syn::Ident> {
    let Type::Path(p) = ty else { return None };
    let id = p.path.get_ident()?;
    (p.qself.is_none() && ["u8", "u16", "u32", "u64", "bool"].iter().any(|s| id == s)).then_some(id)
}

fn body(block: &Block, access: Access<'_>) -> bool {
    let Some((Stmt::Expr(out, None), statements)) = block.stmts.split_last() else {
        return false;
    };
    expression(out, access)
        && statements.iter().all(|stmt| match stmt {
            Stmt::Local(local) => {
                local.attrs.is_empty()
                    && local.modifiers.require_empty().is_ok()
                    && access.binding(&local.pat)
                    && local.init.as_ref().is_some_and(|init| {
                        init.diverge.is_none() && expression(&init.expr, access)
                    })
            }
            Stmt::Expr(Expr::Assign(a), Some(_)) => {
                a.attrs.is_empty() && access.can_assign(&a.left) && expression(&a.right, access)
            }
            _ => false,
        })
}

fn expression(expr: &Expr, access: Access<'_>) -> bool {
    match expr {
        Expr::Path(_) => simple_name(expr).is_some_and(|id| access.name(id)),
        Expr::Lit(e) => e.attrs.is_empty() && matches!(e.lit, Lit::Bool(_) | Lit::Int(_)),
        Expr::Paren(e) => e.attrs.is_empty() && expression(&e.expr, access),
        Expr::Unary(e) => {
            e.attrs.is_empty()
                && match e.op {
                    UnOp::Not(_) => expression(&e.expr, access),
                    UnOp::Deref(_) => access.dereference(&e.expr),
                    _ => false,
                }
        }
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
                && expression(&e.left, access)
                && expression(&e.right, access)
        }
        Expr::Block(e) => e.attrs.is_empty() && e.label.is_none() && body(&e.block, access),
        Expr::Call(c) => {
            access.calls
                && c.attrs.is_empty()
                && simple_name(&c.func).is_some()
                && c.args.iter().all(|a| expression(a, access))
        }
        Expr::If(e) => {
            e.attrs.is_empty()
                && expression(&e.cond, access)
                && body(&e.then_branch, access)
                && e.else_branch
                    .as_ref()
                    .is_some_and(|(_, branch)| expression(branch, access))
        }
        _ => false,
    }
}

pub(crate) struct Input<'a> {
    pub mode: Mode,
    pub source: Cow<'a, str>,
    pub normalized_postcondition: bool,
    pub targets: Vec<Target>,
    /// Validated caller -> helper edges for unfolding and the Lean call audit.
    pub direct_calls: DirectCalls,
}

impl Target {
    pub(crate) fn blocker(&self, name: &str) -> Option<String> {
        match (self.requires, &self.precondition) {
            (false, Precondition::Absent) => None,
            // A whole-receiver getter lists scalar fields, so the number of
            // witness entries can differ from the wrapper's arity.
            (true, Precondition::Witness(inputs)) if !inputs.is_empty() => None,
            (
                true,
                Precondition::Impossible(_)
                | Precondition::Panics { .. }
                | Precondition::Unknown(_),
            ) => Some(format!("{name}: {}", self.precondition)),
            _ => Some(format!("{name}: inconsistent precondition inventory")),
        }
    }
}

impl Input<'_> {
    // Check the complete selection before the verifier partitions it.
    // A loop helper has the same Lean name in every extraction project.
    pub(crate) fn check_loop_names(&self) -> Result<(), Error> {
        for target in self.targets.iter().filter(|t| t.scalar_loop.is_some()) {
            let name = format!("{}_loop", target.name);
            if self.targets.iter().any(|t| t.name == name) {
                return Err(Error::Input(format!(
                    "function {name} conflicts with the extracted loop for {}",
                    target.name
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn check_assumptions(&self) -> Result<(), Error> {
        if let Some(reason) = self
            .targets
            .iter()
            .find_map(|t| crate::guard::name(&t.name))
        {
            return Err(Error::Input(reason));
        }
        if let Some(reason) = self.targets.iter().find_map(|t| t.blocker(&t.name)) {
            return Err(Error::Input(reason));
        }
        Ok(())
    }
}

// Use the parser's token locations, never a textual search for "fn". For
// public functions the new attribute must come before the visibility.
fn insertion(f: &syn::ItemFn) -> (proc_macro2::Span, &'static str) {
    match f.vis {
        syn::Visibility::Inherited => (f.sig.fn_token.span, "fn"),
        _ => (f.vis.span(), "pub"),
    }
}

// hax puts the result and all original arguments in one parameter list.
// Body locals live in a different scope and need no renaming.
fn result_binder(sig: &syn::Signature) -> String {
    let mut name = String::from("verificable_result");
    while sig.inputs.iter().any(|arg| {
        let FnArg::Typed(arg) = arg else { return false };
        matches!(&*arg.pat, Pat::Ident(id) if id.ident == name)
    }) {
        name.push('_');
    }
    name
}

pub(crate) fn test_module(item: &Item) -> bool {
    if let Item::Mod(m) = item
        && matches!(m.vis, syn::Visibility::Inherited)
        && m.ident == "tests"
        && m.content.is_some()
        && let [attr] = m.attrs.as_slice()
        && attr.path().is_ident("cfg")
        && attr
            .parse_args::<syn::Ident>()
            .is_ok_and(|flag| flag == "test")
    {
        true
    } else {
        false
    }
}

pub(crate) fn parse(source: &str) -> Result<Input<'_>, Error> {
    // Keep the strict grammar (no projections or calls), then require the
    // same coverage checks as selection, including contracts in test modules.
    // Selection uses parse_with_calls directly, never this strict entry point.
    let input = parse_with_calls(source, DirectCalls::new())?;
    let scan = crate::scan(source, None)?;
    if !scan.blockers.is_empty() {
        return Err(Error::Input(scan.blockers.join("; ")));
    }
    if scan.scope != crate::Scope::File {
        return Err(Error::Input(
            "strict verification requires a complete file".into(),
        ));
    }
    Ok(input)
}

// Reparse every site in the caller's own byte slice. Only the body gets
// permission to call helpers. Contract expressions keep the strict grammar.
fn matches_body(f: &syn::ItemFn, mut access: Access<'_>, calls: &DirectCalls) -> bool {
    if let Some(expected) = calls.get(&f.sig.ident.to_string()) {
        if !access.by_value()
            || expected.is_empty()
            || !calls::sites(f).is_ok_and(|actual| actual == *expected)
        {
            return false;
        }
        access.calls = true;
    }
    body(&f.block, access)
}

/// Selection supplies only edges between original, statically checked items.
pub(crate) fn parse_with_calls(
    source: &str,
    direct_calls: DirectCalls,
) -> Result<Input<'_>, Error> {
    crate::guard::source(source)?;
    let file = syn::parse_file(source)?;
    if file.shebang.is_some() || !file.attrs.is_empty() || file.items.is_empty() {
        return Err(Error::Input(
            "expected one or more standalone functions and no crate attributes".into(),
        ));
    }
    let shadows_future = file
        .items
        .iter()
        .any(|i| matches!(i, Item::Fn(f) if f.sig.ident == "future"));
    let mut targets = Vec::new();
    let mut plain = Vec::new();
    let mut observers = String::new();
    for item in file.items {
        // Keep this module in the copied source. Rust excludes it from the
        // library build used for extraction and includes it under cargo test.
        if test_module(&item) {
            continue;
        }
        let Item::Fn(f) = item else {
            return Err(Error::Input("only free functions are supported".into()));
        };
        f.modifiers.require_empty()?;
        let sig = &f.sig;
        let name = sig.ident.to_string();
        let integer_methods = minmax::analyze(&f)?.is_some();
        let borrows = if integer_methods {
            // The integer method grammar already checked every by-value binding.
            borrow::Borrows::default()
        } else {
            borrow::Borrows::inputs(sig).ok_or_else(|| borrow::unsupported(sig))?
        };
        let access = borrows.access();
        if !access.by_value() && shadows_future {
            return Err(Error::Input(
                "a function named future conflicts with borrow contracts".into(),
            ));
        }
        let scalar_loop =
            if integer_methods || !access.by_value() || direct_calls.contains_key(&name) {
                None
            } else {
                crate::loops::analyze(&f)
            };
        if !plain_name(&sig.ident)
            || sig.constness.is_some()
            || sig.asyncness.is_some()
            || !matches!(sig.safety, syn::Safety::Default)
            || sig.abi.is_some()
            || sig.variadic.is_some()
            || !sig.generics.params.is_empty()
            || sig.generics.where_clause.is_some()
            || sig.inputs.is_empty()
            || (integer_methods && direct_calls.contains_key(&name))
            || (!integer_methods
                && !matches!(&sig.output, ReturnType::Type(_, ty) if scalar(ty).is_some()))
            || (!integer_methods
                && scalar_loop.is_none()
                && !matches_body(&f, access, &direct_calls))
        {
            return Err(borrow::unsupported(sig));
        }
        if targets.iter().any(|t: &Target| t.name == name) {
            return Err(Error::Input(format!("duplicate function {name}")));
        }
        let mut requires = false;
        let mut ensures = false;
        for attr in &f.attrs {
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
                "requires"
                    if !requires
                        && access.by_value()
                        && expression(&attr.parse_args()?, access) =>
                {
                    requires = true
                }
                "ensures" if !ensures => {
                    let post: syn::ExprClosure = attr.parse_args()?;
                    if !post.attrs.is_empty()
                        || post.asyncness.is_some()
                        || post.constness.is_some()
                        || post.capture.is_some()
                        || post.lifetimes.is_some()
                        || post.modifiers.require_empty().is_err()
                        || post.inputs.len() != 1
                        || !access.result(&post.inputs[0], sig)
                        || !matches!(post.output, ReturnType::Default)
                        || !expression(&post.body, access.post())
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
            if requires {
                return Err(missing_contract(&name));
            }
            plain.push((targets.len(), insertion(&f), result_binder(sig)));
        }
        let observer = borrows.observer(sig);
        if let Some(code) = &observer {
            observers.push_str(code);
        }
        targets.push(Target {
            name,
            arity: sig.inputs.len(),
            borrow_observer: observer.is_some(),
            requires,
            precondition: crate::preconditions::analyze(&f),
            scalar_loop,
        });
    }
    if targets.is_empty() {
        return Err(Error::Input(
            "expected at least one production function".into(),
        ));
    }
    if let Some(caller) = direct_calls
        .keys()
        .find(|&name| !targets.iter().any(|t| t.name == *name))
    {
        return Err(Error::Input(format!("missing direct caller {caller}")));
    }
    if plain.is_empty() {
        let normalized = crate::boolean_contracts::normalize(source)?;
        let normalized_postcondition = normalized.is_some();
        let mut source = normalized.map_or(Cow::Borrowed(source), Cow::Owned);
        if !observers.is_empty() {
            source.to_mut().push_str(&observers);
        }
        return Ok(Input {
            mode: Mode::Contracts,
            normalized_postcondition,
            source,
            targets,
            direct_calls,
        });
    }
    if plain.len() != targets.len() {
        return Err(missing_contract(&targets[plain[0].0].name));
    }
    // syn::parse_file strips a UTF-8 BOM before computing spans.
    let bom = if source.starts_with('\u{feff}') {
        '\u{feff}'.len_utf8()
    } else {
        0
    };
    let mut annotated = String::with_capacity(source.len());
    let mut previous = 0;
    for (_, (span, token), result) in plain {
        let offset = span.byte_range().start + bom;
        let Some(prefix) = source.get(previous..offset) else {
            return Err(Error::Input("invalid function source location".into()));
        };
        if !source[offset..].starts_with(token) {
            return Err(Error::Input("unexpected function source location".into()));
        }
        annotated.push_str(prefix);
        annotated.push_str(&format!("#[hax_lib::ensures(|{result}| true)]\n"));
        previous = offset;
    }
    annotated.push_str(&source[previous..]);
    annotated.push_str(&observers);
    Ok(Input {
        mode: Mode::PanicFreedom,
        source: Cow::Owned(annotated),
        normalized_postcondition: false,
        targets,
        direct_calls,
    })
}

fn missing_contract(name: &str) -> Error {
    Error::Input(format!("{name} needs #[hax_lib::ensures(|result| ...)]"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_insert_attributes_at_real_function_boundaries() {
        let marker = "#[hax_lib::ensures(|verificable_result| true)]\n";
        for bom in ["", "\u{feff}"] {
            let source = format!(
                "{bom}// é 🚀 fn ghost()\r\n/// {{{{\r\npub(crate) fn bump(x: u8) -> u8 {{ x + 1 }}\n\
                 /* fn pretend() */ fn extra(n: u8) -> u8 {{ n + 2 }}\n\
                 #[cfg(test)] mod tests {{ #[test] fn ordinary() {{ assert!(true); }} }}"
            );
            let input = parse(&source).unwrap();
            assert_eq!(input.mode, Mode::PanicFreedom);
            assert_eq!(input.targets.len(), 2);
            assert_eq!(input.source.replace(marker, ""), source);
            assert!(
                input
                    .source
                    .contains(&format!("{marker}pub(crate) fn bump"))
            );
            assert!(input.source.contains(&format!("{marker}fn extra")));
            let reparsed = parse(&input.source).unwrap();
            assert_eq!(reparsed.mode, Mode::Contracts);
            assert_eq!(reparsed.targets, input.targets);
        }
        let source = include_str!("../cases/packet.rs");
        assert!(matches!(parse(source).unwrap().source, Cow::Borrowed(s) if s == source));
    }
}
