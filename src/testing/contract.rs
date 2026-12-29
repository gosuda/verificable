//! Turn the hax_lib attributes into Rust that runs in the test program.
use super::{
    mentions::Mentions,
    types::{Param, Pass},
};
use proc_macro2::{Delimiter, Group, Ident, Span, TokenStream, TokenTree};
use std::collections::HashSet;
use syn::{Attribute, Expr, ExprClosure, Meta, ReturnType, spanned::Spanned};

#[derive(Default, Clone)]
pub(super) struct Contracts {
    pub requires: Option<TokenStream>,
    /// The result pattern and the condition.
    pub ensures: Option<(TokenStream, TokenStream)>,
    /// Must hold once every call has finished or been dropped.
    pub invariant: Option<TokenStream>,
}

impl Contracts {
    /// Everything that the contracts say. They run too.
    pub fn mentions(&self) -> Mentions {
        let mut all = Mentions::default();
        let ensures = self
            .ensures
            .iter()
            .flat_map(|(result, body)| [result, body]);
        for stream in self.requires.iter().chain(&self.invariant).chain(ensures) {
            all.join(&Mentions::new(stream.clone()));
        }
        all
    }

    /// Whether `ensures` says something about the call. A condition such as
    /// `true` holds for every function.
    pub fn checks_result(&self, params: &[Param]) -> bool {
        self.ensures.as_ref().is_some_and(|(result, condition)| {
            let used = Mentions::new(condition.clone()).names;
            let result = Mentions::new(result.clone()).names;
            let mut names = result.iter().chain(params.iter().map(|p| &p.name));
            names.any(|name| used.contains(name))
        })
    }

    /// The value from before the call belongs to a copy. It has another
    /// address and other owners, so a contract must not compare those.
    pub fn comparable(&self, params: &[Param]) -> Result<(), String> {
        let Some((_, body)) = &self.ensures else {
            return Ok(());
        };
        let code = Mentions::new(body.clone());
        let mut copies = params
            .iter()
            .filter(|p| p.copied() && code.names.contains(&p.name));
        let Some(param) = copies.next() else {
            return Ok(());
        };
        let pointer = |path: &Vec<String>| path.ends_with(&["ptr".into(), "eq".into()]);
        let mut found = [
            "ptr_eq",
            "strong_count",
            "weak_count",
            "as_ptr",
            "as_mut_ptr",
            "addr_of",
        ]
        .into_iter()
        .find(|name| code.names.contains(*name));
        if code.paths.iter().any(pointer) {
            found = Some("ptr::eq");
        }
        match found {
            None => Ok(()),
            Some(name) => Err(format!(
                "ensures uses {name}, but {} stands for a copy of the value before the call, which has another address and other owners",
                param.name
            )),
        }
    }
}

/// The names in a contract that stand for the state before the call, and
/// the ones inside `future(...)`.
pub(super) fn states(stream: &TokenStream) -> (HashSet<String>, HashSet<String>) {
    let (mut before, mut after) = (HashSet::new(), HashSet::new());
    let mut future = false;
    for token in stream.clone() {
        match token {
            TokenTree::Ident(id) => {
                future = id == "future";
                before.insert(id.to_string());
                continue;
            }
            TokenTree::Group(g) if future => {
                let (inner, _) = states(&g.stream());
                after.extend(inner);
            }
            TokenTree::Group(g) => {
                let inner = states(&g.stream());
                before.extend(inner.0);
                after.extend(inner.1);
            }
            _ => {}
        }
        future = false;
    }
    (before, after)
}

/// Exactly `any(), verificable::cancel_invariant(...)`. Any other `cfg_attr`
/// could hide a contract, so it is never accepted.
pub(super) fn invariant(attr: &Attribute) -> Option<TokenStream> {
    let Meta::List(list) = &attr.meta else {
        return None;
    };
    if !list.path.is_ident("cfg_attr") {
        return None;
    }
    let tokens: Vec<_> = list.tokens.clone().into_iter().collect();
    let [
        any,
        empty,
        comma,
        tool,
        c1,
        c2,
        name,
        TokenTree::Group(condition),
    ] = tokens.as_slice()
    else {
        return None;
    };
    let ident = |token: &TokenTree, text: &str| matches!(token, TokenTree::Ident(id) if id == text);
    let punct = |token: &TokenTree, ch| matches!(token, TokenTree::Punct(p) if p.as_char() == ch);
    let empty = matches!(empty, TokenTree::Group(g)
        if g.delimiter() == Delimiter::Parenthesis && g.stream().is_empty());
    (ident(any, "any")
        && empty
        && punct(comma, ',')
        && ident(tool, "verificable")
        && punct(c1, ':')
        && punct(c2, ':')
        && ident(name, "cancel_invariant")
        && condition.delimiter() == Delimiter::Parenthesis)
        .then(|| condition.stream())
}

fn hax(attr: &Attribute) -> Option<String> {
    let path = attr.path();
    (path.leading_colon.is_none()
        && path.segments.len() == 2
        && path.segments[0].ident == "hax_lib")
        .then(|| path.segments[1].ident.to_string())
}

/// Attributes to leave out of the test program. They carry the contracts,
/// which run as separate checks. The hax_lib crate is not a dependency there.
pub(super) fn removable(attr: &Attribute) -> bool {
    invariant(attr).is_some()
        || hax(attr)
            .is_some_and(|name| matches!(name.as_str(), "requires" | "ensures" | "attributes"))
}

/// The condition or closure of a contract.
pub(super) fn code(attr: &Attribute) -> Option<TokenStream> {
    let list = attr.meta.require_list().ok();
    invariant(attr).or_else(|| {
        let name = hax(attr)?;
        let contract = matches!(name.as_str(), "requires" | "ensures");
        list.filter(|_| contract).map(|list| list.tokens.clone())
    })
}

const PLAIN: [&str; 11] = [
    "doc",
    "inline",
    "must_use",
    "allow",
    "warn",
    "expect",
    "deny",
    "forbid",
    "cold",
    "track_caller",
    "deprecated",
];

pub(super) fn parse(attrs: &[Attribute], text: &str) -> Result<Contracts, String> {
    let mut contracts = Contracts::default();
    let unique = |slot: bool, name: &str| match slot {
        true => Err(format!("has more than one {name}")),
        false => Ok(()),
    };
    for attr in attrs {
        if attr
            .path()
            .get_ident()
            .is_some_and(|id| PLAIN.iter().any(|p| id == p))
        {
            continue;
        }
        if let Some(condition) = invariant(attr) {
            unique(contracts.invariant.is_some(), "cancel_invariant")?;
            syn::parse2::<Expr>(condition.clone()).map_err(|e| format!("cancel_invariant: {e}"))?;
            contracts.invariant = Some(condition);
            continue;
        }
        match hax(attr).as_deref() {
            Some("requires") => {
                unique(contracts.requires.is_some(), "requires")?;
                let condition: Expr = attr.parse_args().map_err(|e| format!("requires: {e}"))?;
                contracts.requires = Some(tokens(text, &condition)?);
            }
            Some("ensures") => {
                unique(contracts.ensures.is_some(), "ensures")?;
                let post: ExprClosure = attr.parse_args().map_err(|e| format!("ensures: {e}"))?;
                if post.inputs.len() != 1
                    || !matches!(post.output, ReturnType::Default)
                    || post.asyncness.is_some()
                {
                    return Err("ensures needs one closure |result| condition".into());
                }
                contracts.ensures =
                    Some((tokens(text, &post.inputs[0])?, tokens(text, &*post.body)?));
            }
            _ => {
                let name = &text[attr.path().span().byte_range()];
                return Err(format!("has an unsupported attribute `{name}`"));
            }
        }
    }
    let names = contracts.mentions().names;
    for name in ["hax_lib", "forall", "exists", "implies", "fstar", "lean"] {
        if names.contains(name) {
            return Err(format!(
                "the contract uses `{name}`, which cannot run as Rust"
            ));
        }
    }
    Ok(contracts)
}

fn tokens(text: &str, node: &impl Spanned) -> Result<TokenStream, String> {
    text[node.span().byte_range()]
        .parse()
        .map_err(|e| format!("invalid contract: {e}"))
}

/// Names for the values a contract talks about. In hax, the argument itself
/// is the initial state and `future(argument)` the final one. That also
/// works here for a value that changes through a shared reference.
pub(super) fn rewrite(
    stream: TokenStream,
    params: &[Param],
    owner: Option<&str>,
    post: bool,
) -> Result<TokenStream, String> {
    let mut out = Vec::new();
    let mut tokens = stream.into_iter().peekable();
    while let Some(token) = tokens.next() {
        out.push(match token {
            TokenTree::Group(g) => {
                let mut group =
                    Group::new(g.delimiter(), rewrite(g.stream(), params, owner, post)?);
                group.set_span(g.span());
                group.into()
            }
            TokenTree::Ident(id) if id == "self" => ident("verificable_self"),
            TokenTree::Ident(id) if id == "Self" => ident(owner.ok_or("Self needs a method")?),
            TokenTree::Ident(id)
                if id == "future" && matches!(tokens.peek(), Some(TokenTree::Group(_))) =>
            {
                let Some(TokenTree::Group(g)) = tokens.next() else {
                    unreachable!("peeked a group")
                };
                let name = g.stream().to_string();
                let known = params
                    .iter()
                    .any(|p| p.name == name && p.settles());
                if !known || !post {
                    return Err(format!(
                        "future({name}) needs an argument that the caller can see change, such as &mut T or &Cell<T>, and only works in ensures"
                    ));
                }
                ident(&format!("verificable_final_{name}"))
            }
            other => other,
        });
    }
    Ok(out.into_iter().collect())
}

/// Names in an invariant stand for the final state, and `old(...)` for the
/// state before the calls. Arguments passed by value do not outlive a call.
pub(super) fn rewrite_invariant(
    stream: TokenStream,
    params: &[Param],
    owner: Option<&str>,
    old: &str,
) -> Result<TokenStream, String> {
    let names = Contracts {
        invariant: Some(stream.clone()),
        ..Contracts::default()
    }
    .mentions()
    .names;
    let named = |value: bool| {
        params
            .iter()
            .find(|p| (p.pass == Pass::Value) == value && names.contains(&p.name))
    };
    if let Some(param) = named(true) {
        return Err(format!(
            "cancel_invariant cannot use {}, which is passed by value and does not outlive the call",
            param.name
        ));
    }
    if named(false).is_none() {
        return Err("cancel_invariant must use an argument that outlives the call".into());
    }
    let stream = initial(
        stream,
        &old.parse().map_err(|e| format!("invalid name: {e}"))?,
    );
    rewrite(stream, params, owner, false)
}

/// Turn `old(EXPR)` into a block that binds the initial state.
fn initial(stream: TokenStream, bindings: &TokenStream) -> TokenStream {
    let mut out = Vec::new();
    let mut tokens = stream.into_iter().peekable();
    while let Some(token) = tokens.next() {
        out.push(match token {
            TokenTree::Ident(id)
                if id == "old" && matches!(tokens.peek(), Some(TokenTree::Group(g)) if g.delimiter() == Delimiter::Parenthesis) =>
            {
                let mut body = bindings.clone();
                body.extend(tokens.next());
                // Parentheses keep `old(a) < b` an expression at the start.
                let block = Group::new(Delimiter::Brace, body);
                Group::new(Delimiter::Parenthesis, TokenTree::from(block).into()).into()
            }
            TokenTree::Group(g) => {
                let mut group = Group::new(g.delimiter(), initial(g.stream(), bindings));
                group.set_span(g.span());
                group.into()
            }
            other => other,
        });
    }
    out.into_iter().collect()
}

fn ident(name: &str) -> TokenTree {
    Ident::new(name, Span::call_site()).into()
}
