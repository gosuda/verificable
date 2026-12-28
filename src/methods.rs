//! Project a single inherent method to a free function over its entire input
//! state. The method body is copied verbatim. Only the wrapper has a spec.
use crate::{Mode, input::Target};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use syn::{
    Attribute, BinOp, Block, Expr, Fields, FnArg, Generics, Ident, ImplItem, ImplItemFn, Item,
    ItemEnum, ItemImpl, ItemStruct, Lit, Member, Meta, Pat, ReceiverKind, ReturnType, Stmt, Type,
    UnOp, UseTree,
};
use syn::{punctuated::Punctuated, spanned::Spanned};

#[derive(Debug)]
pub(crate) struct Method {
    pub name: String,
    pub range: Range<usize>,
    pub projection: Result<Projection, String>,
}

#[derive(Debug)]
pub(crate) struct Projection {
    pub owner: String,
    pub definition: String,
    /// Same-file enum definitions in dependency order, each included once.
    pub dependencies: Vec<(String, String)>,
    pub implementation: String,
    pub wrapper: String,
    pub target: Target,
    pub mode: Mode,
}

pub(crate) fn analyze(source: &str, file: &syn::File) -> Vec<Method> {
    // syn::parse_file removes these before assigning byte positions.
    let original_len = source.len();
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let code = source
        .strip_prefix(file.shebang.as_deref().unwrap_or(""))
        .unwrap_or(source);
    let offset = original_len - code.len();
    let definitions = Definitions::new(file);
    let mut taken: HashSet<_> = file
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(f) => Some(key(&f.sig.ident)),
            Item::Const(c) => Some(key(&c.ident)),
            Item::Static(s) => Some(key(&s.ident)),
            _ => None,
        })
        .collect();
    let mut methods: Vec<Method> = Vec::new();
    let mut seen = HashMap::new();
    for item in &file.items {
        let Item::Impl(block) = item else { continue };
        let owner = match &*block.self_ty {
            Type::Path(t) => t
                .path
                .segments
                .iter()
                .map(|s| key(&s.ident))
                .collect::<Vec<_>>()
                .join("::"),
            _ => "<unsupported>".into(),
        };
        for item in &block.items {
            let ImplItem::Fn(f) = item else { continue };
            let name = format!("{owner}::{}", key(&f.sig.ident));
            let span = f.span().byte_range();
            let projection = if let Some(index) = seen.insert(name.clone(), methods.len()) {
                let reason = format!("duplicate method {name}");
                methods[index].projection = Err(reason.clone());
                Err(reason)
            } else {
                project(code, block, f, &owner, &definitions, &mut taken)
            };
            methods.push(Method {
                name,
                range: span.start + offset..span.end + offset,
                projection,
            });
        }
    }
    methods
}

// A raw identifier cannot hide a duplicate declaration.
fn key(id: &Ident) -> String {
    id.to_string().trim_start_matches("r#").into()
}

fn plain(name: &str) -> bool {
    name.starts_with(|c: char| c.is_ascii_lowercase())
        && name
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
}

fn simple(generics: &Generics) -> bool {
    generics.lt_token.is_none() && generics.where_clause.is_none()
}

fn doc(attr: &Attribute) -> bool {
    matches!(attr.style, syn::AttrStyle::Outer)
        && attr.path().is_ident("doc")
        && matches!(&attr.meta, Meta::NameValue(m)
            if matches!(&m.value, Expr::Lit(l) if l.attrs.is_empty() && matches!(l.lit, Lit::Str(_))))
}

fn hax(attr: &Attribute, name: &str) -> bool {
    let path = attr.path();
    matches!(attr.style, syn::AttrStyle::Outer)
        && path.leading_colon.is_none()
        && path.segments.len() == 2
        && path.segments[0].ident == "hax_lib"
        && path.segments[1].ident == name
        && path.segments.iter().all(|s| s.arguments.is_none())
}

// Resolve state types without importing aliases, running macros, or guessing
// what a glob brings into scope. A collision invalidates every declaration.
#[derive(Default)]
struct Definitions<'a> {
    names: HashMap<String, Option<&'a Item>>,
    glob: bool,
}

impl<'a> Definitions<'a> {
    fn new(file: &'a syn::File) -> Self {
        let mut defs = Self::default();
        for item in &file.items {
            let id = match item {
                Item::Struct(s) => &s.ident,
                Item::Enum(e) => &e.ident,
                Item::Type(t) => &t.ident,
                Item::Union(u) => &u.ident,
                Item::Mod(m) => {
                    defs.glob |= m.attrs.iter().any(|a| a.path().is_ident("macro_use"));
                    &m.ident
                }
                Item::Trait(t) => &t.ident,
                Item::TraitAlias(t) => &t.ident,
                Item::ExternCrate(e) => {
                    defs.glob |= e.attrs.iter().any(|a| a.path().is_ident("macro_use"));
                    e.rename.as_ref().map_or(&e.ident, |(_, id)| id)
                }
                Item::Use(u) => {
                    defs.import(&u.tree, None);
                    continue;
                }
                _ => continue,
            };
            defs.names
                .entry(key(id))
                .and_modify(|v| *v = None)
                .or_insert(Some(item));
        }
        defs
    }

    fn import(&mut self, tree: &UseTree, parent: Option<&Ident>) {
        let id = match tree {
            UseTree::Path(t) => return self.import(&t.tree, Some(&t.ident)),
            UseTree::Group(t) => {
                for child in &t.items {
                    self.import(child, parent);
                }
                return;
            }
            UseTree::Glob(_) => {
                self.glob = true;
                return;
            }
            UseTree::Name(t) if t.ident == "self" => parent.unwrap_or(&t.ident),
            UseTree::Name(t) => &t.ident,
            UseTree::Rename(t) => &t.rename,
        };
        self.names.insert(key(id), None);
    }

    fn data_attributes(&self, attrs: &[Attribute]) -> Result<(), String> {
        let mut derives = HashSet::new();
        for a in attrs.iter().filter(|a| !doc(a)) {
            if !a.path().is_ident("derive") || !matches!(a.style, syn::AttrStyle::Outer) {
                return Err("unsupported data type attribute or cfg".into());
            }
            let traits = a
                .parse_args_with(Punctuated::<Ident, syn::Token![,]>::parse_terminated)
                .map_err(|_| "expected simple built-in derive names")?;
            for id in traits {
                let name = id.to_string();
                if !matches!(
                    name.as_str(),
                    "Debug" | "Copy" | "Clone" | "PartialEq" | "Eq"
                ) || self.names.contains_key(&name)
                    || !derives.insert(name)
                {
                    return Err(format!("unsupported, shadowed or duplicate derive {id}"));
                }
            }
        }
        Ok(())
    }

    fn enumeration(&self, ty: &Type) -> Result<&'a ItemEnum, String> {
        if let Type::Path(p) = ty
            && p.qself.is_none()
            && let Some(id) = p.path.get_ident()
        {
            match self.names.get(&id.to_string()) {
                Some(Some(Item::Enum(e))) => return Ok(e),
                Some(None) => return Err(format!("ambiguous or duplicate enum {id}")),
                _ => {}
            }
        }
        Err("expected a scalar or unique local enum, without references or aliases".into())
    }

    fn dependencies(
        &self,
        code: &str,
        roots: Vec<&ItemEnum>,
    ) -> Result<Vec<(String, String)>, String> {
        // A stack keeps a long chain of flat declarations off the Rust call
        // stack. Visiting an active enum would require recursive state.
        let mut pending: Vec<_> = roots.into_iter().map(|e| (e, false)).collect();
        let mut active = HashSet::new();
        let mut seen = HashSet::new();
        let mut output = Vec::new();
        while let Some((e, finished)) = pending.pop() {
            let name = key(&e.ident);
            if finished {
                active.remove(&name);
                seen.insert(name.clone());
                let text = code
                    .get(e.span().byte_range())
                    .ok_or("invalid enum source range")?;
                output.push((name, text.into()));
                continue;
            }
            if seen.contains(&name) {
                continue;
            }
            if !active.insert(name.clone()) {
                return Err(format!("cyclic enum dependency on {name}"));
            }
            if !simple(&e.generics) || e.variants.is_empty() {
                return Err(format!("expected a nonempty, non-generic enum {name}"));
            }
            self.data_attributes(&e.attrs)?;
            pending.push((e, true));
            let mut variants = HashSet::new();
            for v in &e.variants {
                if !v.attrs.iter().all(doc)
                    || v.discriminant.is_some()
                    || !variants.insert(key(&v.ident))
                {
                    return Err(format!(
                        "unsupported or duplicate variant {name}::{}",
                        v.ident
                    ));
                }
                validate_fields(&v.fields)?;
                for f in &v.fields {
                    if scalar(&f.ty).is_err() {
                        pending.push((self.enumeration(&f.ty)?, false));
                    }
                }
            }
        }
        Ok(output)
    }
}

fn project(
    code: &str,
    block: &ItemImpl,
    f: &ImplItemFn,
    owner: &str,
    definitions: &Definitions<'_>,
    taken: &mut HashSet<String>,
) -> Result<Projection, String> {
    if block.trait_.is_some() {
        return Err("trait impls are unsupported".into());
    }
    if block.unsafety.is_some()
        || block.modifiers.require_empty().is_err()
        || !simple(&block.generics)
        || !matches!(&*block.self_ty, Type::Path(t) if t.qself.is_none() && t.path.is_ident(owner))
    {
        return Err("expected a non-generic inherent impl on a local struct name".into());
    }
    let mut attributes = false;
    for attr in block.attrs.iter().filter(|a| !doc(a)) {
        if attributes || !hax(attr, "attributes") || !matches!(attr.meta, Meta::Path(_)) {
            return Err("duplicate or unsupported impl attribute (including cfg)".into());
        }
        attributes = true;
    }
    let s = match definitions.names.get(owner) {
        Some(Some(Item::Struct(s))) => s,
        Some(None) => return Err(format!("ambiguous or duplicate struct {owner}")),
        _ => {
            return Err(format!(
                "expected struct {owner} in the same file, without aliases"
            ));
        }
    };
    if definitions.glob {
        return Err("globs and macro imports make name resolution ambiguous".into());
    }
    if definitions.names.contains_key("hax_lib") {
        return Err("shadowed hax_lib path".into());
    }
    if SCALARS.iter().any(|ty| definitions.names.contains_key(*ty)) {
        return Err("shadowed scalar type".into());
    }
    let State {
        scalars,
        dependencies,
    } = fields(s, definitions, code)?;
    let call = Call::parse(scalars, f, !dependencies.is_empty())?;
    Check::new(&call, Context::Body)
        .block(&f.block)?
        .expect(kind(call.output))?;
    let (pre, post) = call.contracts(code, &f.attrs, attributes)?;
    let mode = if post.is_some() {
        Mode::Contracts
    } else {
        Mode::PanicFreedom
    };
    let start = match f.vis {
        syn::Visibility::Inherited => f.sig.span(),
        _ => f.vis.span(),
    };
    let function = code
        .get(start.byte_range().start..f.block.brace_token.span.close().byte_range().end)
        .ok_or("invalid method source range")?;
    let definition = code
        .get(s.span().byte_range())
        .ok_or("invalid struct source range")?;

    // The hex encoding distinguishes even owners whose names differ only in
    // case. Free functions in the source may already occupy this name.
    let encoded: String = owner.bytes().map(|b| format!("{b:02x}")).collect();
    let mut name = format!("verificable_method_{encoded}_{}", f.sig.ident);
    while definitions.names.contains_key(&name) || !taken.insert(name.clone()) {
        name.push('_');
    }
    let wrapper = call.wrapper(s, &f.sig.ident, &name, pre.as_deref(), post.as_deref());
    let precondition = if pre.is_some() {
        let function = syn::parse_str::<syn::ItemFn>(&wrapper)
            .map_err(|e| format!("invalid projected method wrapper: {e}"))?;
        if call.receiver == Receiver::WholeGetter {
            crate::preconditions::analyze_getter(
                &function,
                call.fields.iter().map(|f| (f.name.as_str(), f.ty)),
            )
        } else {
            crate::preconditions::analyze(&function)
        }
    } else {
        crate::Precondition::Absent
    };
    Ok(Projection {
        owner: owner.into(),
        definition: definition.into(),
        dependencies,
        implementation: format!("impl {owner} {{\n{function}\n}}"),
        wrapper,
        target: Target {
            name,
            arity: if call.receiver == Receiver::WholeGetter {
                1
            } else {
                call.fields.len() + call.args.len()
            },
            requires: pre.is_some(),
            precondition,
            scalar_loop: None,
        },
        mode,
    })
}

struct Binding {
    name: String,
    ty: &'static str,
}

const SCALARS: [&str; 5] = ["u8", "u16", "u32", "u64", "bool"];

fn scalar(ty: &Type) -> Result<&'static str, String> {
    SCALARS
        .into_iter()
        .find(|t| matches!(ty, Type::Path(p) if p.qself.is_none() && p.path.is_ident(t)))
        .ok_or_else(|| {
            "expected u8, u16, u32, u64 or bool by value, without references or aliases".into()
        })
}

fn binding(pat: &Pat) -> Result<String, String> {
    if let Pat::Ident(p) = pat
        && p.attrs.is_empty()
        && p.by_ref.is_none()
        && p.mutability.is_none()
        && p.subpat.is_none()
        && plain(&p.ident.to_string())
    {
        Ok(p.ident.to_string())
    } else {
        Err("expected an immutable lowercase scalar binding".into())
    }
}

fn validate_fields(fields: &Fields) -> Result<(), String> {
    let mut names = HashSet::new();
    for f in fields {
        if !f.attrs.iter().all(doc) || f.modifiers.require_empty().is_err() || f.default.is_some() {
            return Err("unsupported field attribute, cfg or default".into());
        }
        if let Some(id) = &f.ident {
            let name = id.to_string();
            if !plain(&name) || !names.insert(name) {
                return Err(format!("unsupported or duplicate field {id}"));
            }
        }
    }
    Ok(())
}

struct State {
    // An enum in the state forces the entire original struct into the wrapper.
    // Only scalar fields are accessible in the supported expression language.
    scalars: Vec<Binding>,
    dependencies: Vec<(String, String)>,
}

fn fields(s: &ItemStruct, defs: &Definitions<'_>, code: &str) -> Result<State, String> {
    if !simple(&s.generics) {
        return Err("expected a non-generic struct".into());
    }
    defs.data_attributes(&s.attrs)?;
    if !matches!(&s.fields, Fields::Named(f) if !f.named.is_empty()) {
        return Err("expected at least one named field".into());
    }
    validate_fields(&s.fields)?;
    let mut scalars = Vec::new();
    let mut enums = Vec::new();
    for f in &s.fields {
        if let Ok(ty) = scalar(&f.ty) {
            scalars.push(Binding {
                name: f.ident.as_ref().unwrap().to_string(),
                ty,
            });
        } else {
            enums.push(defs.enumeration(&f.ty)?);
        }
    }
    Ok(State {
        scalars,
        dependencies: defs.dependencies(code, enums)?,
    })
}

#[derive(Clone, Copy, PartialEq)]
enum Receiver {
    Shared,
    Mutable,
    Associated,
    WholeGetter,
}

struct Call {
    receiver: Receiver,
    fields: Vec<Binding>,
    args: Vec<Binding>,
    output: &'static str,
    prefix: String,
}

impl Call {
    fn parse(mut fields: Vec<Binding>, f: &ImplItemFn, whole: bool) -> Result<Self, String> {
        let sig = &f.sig;
        if !plain(&sig.ident.to_string())
            || f.modifiers.require_empty().is_err()
            || sig.asyncness.is_some()
            || !matches!(sig.safety, syn::Safety::Default)
            || sig.abi.is_some()
            || sig.variadic.is_some()
            || !simple(&sig.generics)
        {
            return Err("expected a safe, non-generic Rust method with a lowercase name".into());
        }
        let mut receiver = Receiver::Associated;
        let mut args = Vec::new();
        for (i, arg) in sig.inputs.iter().enumerate() {
            match arg {
                FnArg::Receiver(r) if i == 0 && r.attrs.is_empty() && r.mutability.is_none() => {
                    receiver = match r.kind {
                        ReceiverKind::Reference(_, None, None) => Receiver::Shared,
                        ReceiverKind::Reference(_, None, Some(_)) => Receiver::Mutable,
                        _ => return Err("expected &self or &mut self".into()),
                    };
                }
                FnArg::Typed(p) if p.attrs.is_empty() => {
                    let name = binding(&p.pat)?;
                    if args.iter().any(|b: &Binding| b.name == name) {
                        return Err(format!("duplicate parameter {name}"));
                    }
                    args.push(Binding {
                        name,
                        ty: scalar(&p.ty)?,
                    });
                }
                _ => return Err("unsupported method parameter or attribute".into()),
            }
        }
        if whole || sig.constness.is_some() {
            if receiver != Receiver::Shared
                || !args.is_empty()
                || !matches!(f.block.stmts.as_slice(), [Stmt::Expr(Expr::Field(_), None)])
            {
                return Err(
                    "enum state or const fn requires a direct scalar getter on &self".into(),
                );
            }
            if whole {
                receiver = Receiver::WholeGetter;
            }
        }
        if receiver == Receiver::Associated {
            fields.clear();
            if args.is_empty() {
                return Err("associated functions need at least one scalar input".into());
            }
        }
        let output = match &sig.output {
            ReturnType::Default => "()",
            ReturnType::Type(_, t) if matches!(&**t, Type::Tuple(t) if t.elems.is_empty()) => "()",
            ReturnType::Type(_, ty) => scalar(ty)?,
        };
        if output == "()" && receiver != Receiver::Mutable {
            return Err("expected a scalar result, or unit for &mut self".into());
        }
        // Method locals stay in their own scope. The wrapper and contract
        // introduce no identifiers that could capture a method parameter.
        let mut prefix = String::from("verificable_");
        while args.iter().any(|arg| arg.name.starts_with(&prefix)) {
            prefix.push('_');
        }
        Ok(Self {
            receiver,
            fields,
            args,
            output,
            prefix,
        })
    }

    fn contracts(
        &self,
        code: &str,
        attrs: &[Attribute],
        attributes: bool,
    ) -> Result<(Option<String>, Option<String>), String> {
        let mut pre = None;
        let mut post = None;
        for attr in attrs.iter().filter(|a| !doc(a)) {
            if hax(attr, "requires") && pre.is_none() {
                let expr = attr
                    .parse_args::<Expr>()
                    .map_err(|e| format!("invalid requires: {e}"))?;
                pre = Some(Check::new(self, Context::Pre).predicate(code, &expr)?);
            } else if hax(attr, "ensures") && post.is_none() {
                let c = attr
                    .parse_args::<syn::ExprClosure>()
                    .map_err(|e| format!("invalid ensures: {e}"))?;
                if !c.attrs.is_empty()
                    || c.modifiers.require_empty().is_err()
                    || c.lifetimes.is_some()
                    || c.asyncness.is_some()
                    || c.constness.is_some()
                    || c.capture.is_some()
                    || !matches!(c.output, ReturnType::Default)
                    || c.inputs.len() != 1
                {
                    return Err("expected an ensures closure |result| expression".into());
                }
                let result = match &c.inputs[0] {
                    Pat::Wild(w) if w.attrs.is_empty() => None,
                    p => Some(binding(p)?),
                };
                if self.args.iter().any(|a| Some(&a.name) == result.as_ref()) {
                    return Err("ensures result shadows a method parameter".into());
                }
                post = Some(
                    Check::new(self, Context::Post(result.as_deref())).predicate(code, &c.body)?,
                );
            } else {
                return Err(
                    "duplicate or unsupported method contract or attribute (including cfg)".into(),
                );
            }
        }
        if pre.is_some() && post.is_none() {
            return Err("requires needs a corresponding #[hax_lib::ensures(|result| ...)]".into());
        }
        if post.is_some() && !attributes {
            return Err("method contracts need #[hax_lib::attributes] on the impl".into());
        }
        Ok((pre, post))
    }

    fn wrapper(
        &self,
        s: &ItemStruct,
        method: &Ident,
        name: &str,
        pre: Option<&str>,
        post: Option<&str>,
    ) -> String {
        let owner = &s.ident;
        let p = &self.prefix;
        let mut params = Vec::new();
        let mut fields = Vec::new();
        if self.receiver == Receiver::WholeGetter {
            params.push(format!("{p}self: {owner}"));
        } else {
            for (i, field) in self.fields.iter().enumerate() {
                params.push(format!("{p}field{i}: {}", field.ty));
                fields.push(format!("{}: {p}field{i}", field.name));
            }
        }
        for arg in &self.args {
            params.push(format!("{}: {}", arg.name, arg.ty));
        }
        let args = self
            .args
            .iter()
            .map(|a| a.name.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let mut output = self.output.to_owned();
        let mut body = String::new();
        if self.receiver == Receiver::Associated {
            body.push_str(&format!("{owner}::{method}({args})"));
        } else if self.receiver == Receiver::WholeGetter {
            body.push_str(&format!("{p}self.{method}()"));
        } else {
            let mutable = self.receiver == Receiver::Mutable;
            let qualifier = if mutable { "mut " } else { "" };
            body.push_str(&format!(
                "let {qualifier}{p}self = {owner} {{ {} }};\n    ",
                fields.join(", ")
            ));
            let call = format!("{p}self.{method}({args})");
            if mutable {
                // Reading the final state only after this statement prevents
                // any overlap with the call's mutable borrow.
                let mut values = vec![format!("{p}result")];
                let mut types = vec![self.output];
                for field in &self.fields {
                    values.push(format!("{p}self.{}", field.name));
                    types.push(field.ty);
                }
                output = format!("({})", types.join(", "));
                body.push_str(&format!(
                    "let {p}result = {call};\n    ({})",
                    values.join(", ")
                ));
            } else {
                body.push_str(&call);
            }
        }
        let pre = pre.map_or_else(String::new, |s| format!("#[hax_lib::requires({s})]\n"));
        let post = post.unwrap_or("true");
        let params = params.join(", ");
        let visibility = if self.receiver == Receiver::WholeGetter
            && !matches!(s.vis, syn::Visibility::Public(_))
        {
            "pub(crate)"
        } else {
            "pub"
        };
        format!(
            "{pre}#[hax_lib::ensures(|{p}out| {post})]\n{visibility} fn {name}({params}) -> {output} {{\n    {body}\n}}"
        )
    }
}

// An unsuffixed integer can take the width of its context. Rust still checks
// literal ranges and inferred types in the generated crate.
#[derive(Clone, Copy, PartialEq)]
enum Kind {
    Bool,
    Number(&'static str),
    Unit,
}

fn kind(ty: &'static str) -> Kind {
    match ty {
        "bool" => Kind::Bool,
        "()" => Kind::Unit,
        _ => Kind::Number(ty),
    }
}

impl Kind {
    fn expect(self, expected: Self) -> Result<Self, String> {
        match (self, expected) {
            (Self::Number(""), Self::Number(_)) => Ok(expected),
            (Self::Number(_), Self::Number("")) => Ok(self),
            _ if self == expected => Ok(self),
            _ => Err("incompatible scalar or unit expression".into()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Context<'a> {
    Body,
    Pre,
    Post(Option<&'a str>),
}

struct Check<'a> {
    call: &'a Call,
    context: Context<'a>,
    locals: Vec<(String, Kind)>,
    edits: Vec<(Range<usize>, String)>,
}

fn path_is(expr: &Expr, name: &str) -> bool {
    matches!(expr, Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none() && p.path.is_ident(name))
}

impl<'a> Check<'a> {
    fn new(call: &'a Call, context: Context<'a>) -> Self {
        Self {
            call,
            context,
            locals: Vec::new(),
            edits: Vec::new(),
        }
    }

    // Reuse the parsed expression's exact operators, grouping and literals.
    // Edits are disjoint AST leaves visited in source order, never text matches.
    fn predicate(mut self, code: &str, expr: &Expr) -> Result<String, String> {
        self.expr(expr)?.expect(Kind::Bool)?;
        let range = expr.span().byte_range();
        let mut start = range.start;
        let mut predicate = String::new();
        for (span, replacement) in self.edits {
            predicate.push_str(
                code.get(start..span.start)
                    .ok_or("invalid contract source range")?,
            );
            predicate.push_str(&replacement);
            start = span.end;
        }
        predicate.push_str(
            code.get(start..range.end)
                .ok_or("invalid contract source range")?,
        );
        Ok(predicate)
    }

    fn block(&mut self, block: &Block) -> Result<Kind, String> {
        let start = self.locals.len();
        let mut result = Kind::Unit;
        for stmt in &block.stmts {
            result = match stmt {
                Stmt::Local(l)
                    if l.attrs.is_empty()
                        && l.modifiers.require_empty().is_ok()
                        && self.context == Context::Body =>
                {
                    let init = l
                        .init
                        .as_ref()
                        .filter(|i| i.diverge.is_none())
                        .ok_or("expected an initialized immutable scalar local")?;
                    let value = self.expr(&init.expr)?;
                    self.locals.push((binding(&l.pat)?, value));
                    Kind::Unit
                }
                Stmt::Expr(e, None) => self.expr(e)?,
                Stmt::Expr(e, Some(_)) if self.context == Context::Body => {
                    self.expr(e)?;
                    Kind::Unit
                }
                _ => {
                    return Err("unsupported statement (contracts must be pure expressions)".into());
                }
            };
        }
        self.locals.truncate(start);
        Ok(result)
    }

    fn variable(&mut self, id: &Ident) -> Result<Kind, String> {
        if let Some((_, ty)) = self.locals.iter().rev().find(|(name, _)| id == name) {
            return Ok(*ty);
        }
        if let Context::Post(Some(result)) = self.context
            && id == result
        {
            if self.call.output == "()" {
                return Err(
                    "a unit write has no result binding, use |_| and future(self).field".into(),
                );
            }
            let suffix = if self.call.receiver == Receiver::Mutable {
                ".0"
            } else {
                ""
            };
            self.edits.push((
                id.span().byte_range(),
                format!("{}out{suffix}", self.call.prefix),
            ));
            return Ok(kind(self.call.output));
        }
        self.call
            .args
            .iter()
            .find(|a| id == &a.name)
            .map(|a| kind(a.ty))
            .ok_or_else(|| {
                format!("unknown or unsupported binding {id} (use self only as self.field)")
            })
    }

    fn field(&mut self, field: &syn::ExprField) -> Result<Kind, String> {
        let Member::Named(name) = &field.member else {
            return Err("expected a named scalar field".into());
        };
        let (index, binding) = self
            .call
            .fields
            .iter()
            .enumerate()
            .find(|(_, f)| name == &f.name)
            .ok_or_else(|| format!("unknown receiver field {name}"))?;
        let p = &self.call.prefix;
        let value = if path_is(&field.base, "self") && self.call.receiver == Receiver::WholeGetter {
            format!("{p}self.{name}")
        } else if path_is(&field.base, "self") {
            format!("{p}field{index}")
        } else if let Expr::Call(c) = &*field.base
            && c.attrs.is_empty()
            && path_is(&c.func, "future")
            && c.args.len() == 1
            && path_is(&c.args[0], "self")
        {
            if !matches!(self.context, Context::Post(_)) || self.call.receiver != Receiver::Mutable
            {
                return Err("future(self) is only valid in an &mut self postcondition".into());
            }
            if self.call.args.iter().any(|a| a.name == "future")
                || self.context == Context::Post(Some("future"))
            {
                return Err("a parameter or result shadows future(self)".into());
            }
            format!("{p}out.{}", index + 1)
        } else {
            return Err("only self.field or future(self).field is supported".into());
        };
        if self.context != Context::Body {
            self.edits.push((field.span().byte_range(), value));
        }
        Ok(kind(binding.ty))
    }

    fn write(&mut self, lhs: &Expr, rhs: &Expr, compound: bool) -> Result<Kind, String> {
        if self.context != Context::Body
            || self.call.receiver != Receiver::Mutable
            || !matches!(lhs, Expr::Field(f) if path_is(&f.base, "self"))
        {
            return Err("writes require a direct field of &mut self in the method body".into());
        }
        let ty = self.expr(lhs)?;
        if compound {
            ty.expect(Kind::Number(""))?;
        }
        self.expr(rhs)?.expect(ty)?;
        Ok(Kind::Unit)
    }

    fn expr(&mut self, expr: &Expr) -> Result<Kind, String> {
        match expr {
            Expr::Path(e) if e.attrs.is_empty() && e.qself.is_none() => {
                self.variable(e.path.get_ident().ok_or("expected a simple binding")?)
            }
            Expr::Field(e) if e.attrs.is_empty() => self.field(e),
            Expr::Lit(e) if e.attrs.is_empty() => match &e.lit {
                Lit::Bool(_) => Ok(Kind::Bool),
                Lit::Int(n) if n.suffix().is_empty() => Ok(Kind::Number("")),
                Lit::Int(n) => SCALARS
                    .into_iter()
                    .find(|&ty| ty != "bool" && n.suffix() == ty)
                    .map(Kind::Number)
                    .ok_or_else(|| "unsupported integer suffix".into()),
                _ => Err("expected a Boolean or unsigned integer literal".into()),
            },
            Expr::Tuple(e) if e.attrs.is_empty() && e.elems.is_empty() => Ok(Kind::Unit),
            Expr::Paren(e) if e.attrs.is_empty() => self.expr(&e.expr),
            Expr::Unary(e) if e.attrs.is_empty() && matches!(e.op, UnOp::Not(_)) => {
                match self.expr(&e.expr)? {
                    Kind::Unit => Err("cannot negate unit".into()),
                    scalar => Ok(scalar),
                }
            }
            Expr::Assign(e) if e.attrs.is_empty() => self.write(&e.left, &e.right, false),
            Expr::Binary(e) if e.attrs.is_empty() => {
                use BinOp::*;
                if matches!(
                    e.op,
                    AddAssign(_) | SubAssign(_) | MulAssign(_) | DivAssign(_) | RemAssign(_)
                ) {
                    return self.write(&e.left, &e.right, true);
                }
                let lhs = self.expr(&e.left)?;
                let operands = self.expr(&e.right)?.expect(lhs)?;
                match e.op {
                    Add(_) | Sub(_) | Mul(_) | Div(_) | Rem(_) => operands.expect(Kind::Number("")),
                    And(_) | Or(_) => operands.expect(Kind::Bool),
                    Eq(_) | Ne(_) | Lt(_) | Le(_) | Gt(_) | Ge(_) if operands != Kind::Unit => {
                        Ok(Kind::Bool)
                    }
                    _ => Err("unsupported scalar operator".into()),
                }
            }
            Expr::Block(e) if e.attrs.is_empty() && e.label.is_none() => self.block(&e.block),
            Expr::If(e) if e.attrs.is_empty() => {
                self.expr(&e.cond)?.expect(Kind::Bool)?;
                let yes = self.block(&e.then_branch)?;
                match &e.else_branch {
                    Some((_, no)) => self.expr(no)?.expect(yes),
                    None => yes.expect(Kind::Unit),
                }
            }
            Expr::Call(_) | Expr::MethodCall(_) => Err("opaque calls are unsupported".into()),
            Expr::Reference(_) => Err("references and aliases are unsupported".into()),
            _ => Err("unsupported method expression or attribute".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn methods(source: &str) -> Vec<Method> {
        analyze(source, &syn::parse_file(source).unwrap())
    }

    fn one(source: &str) -> Projection {
        let mut found = methods(source);
        assert_eq!(found.len(), 1);
        let p = found.pop().unwrap().projection.unwrap();
        let dependencies = p
            .dependencies
            .iter()
            .map(|(_, source)| source.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        syn::parse_file(&format!(
            "{dependencies}\n{}\n{}\n{}",
            p.definition, p.implementation, p.wrapper
        ))
        .unwrap();
        p
    }

    fn reject(source: &str, reason: &str) {
        let found = methods(source);
        assert!(!found.is_empty());
        for method in found {
            let error = method.projection.unwrap_err();
            assert!(error.contains(reason), "{source}\n{error}");
        }
    }

    #[test]
    fn reading_get_has_one_input_and_calls_the_original_method() {
        let p = one(
            "pub struct Reading { pub value: u32 } impl Reading { pub fn get(&self) -> u32 { self.value } }",
        );
        assert_eq!(p.mode, Mode::PanicFreedom);
        assert_eq!(p.owner, "Reading");
        assert_eq!(p.definition, "pub struct Reading { pub value: u32 }");
        assert!(p.dependencies.is_empty());
        assert_eq!(
            p.implementation,
            "impl Reading {\npub fn get(&self) -> u32 { self.value }\n}"
        );
        assert_eq!(p.target.name, "verificable_method_52656164696e67_get");
        assert_eq!(p.target.arity, 1);
        assert!(!p.target.requires);
        assert_eq!(
            p.wrapper,
            "#[hax_lib::ensures(|verificable_out| true)]\n\
            pub fn verificable_method_52656164696e67_get(verificable_field0: u32) -> u32 {\n    \
            let verificable_self = Reading { value: verificable_field0 };\n    \
            verificable_self.get()\n}"
        );
    }

    #[test]
    fn source_ranges_include_outer_attributes_but_not_other_methods() {
        let definition = "/// 값\r\npub struct Account { balance: u64, active: bool }";
        let body = "pub(crate) fn balance(&self) -> u64 { /* 🚀 */ self.balance }";
        let method = format!("/// amount\r\n#[hax_lib::ensures(|r| r == self.balance)]\r\n{body}");
        for prefix in ["", "\u{feff}", "\u{feff}#!/usr/bin/env rust-script\r\n"] {
            let source = format!(
                "{prefix}// é fn ghost()\r\n{definition}\r\n\
                #[hax_lib::attributes] impl Account {{ {method} \r\n fn other(&self) -> u64 {{ panic!() }} }}"
            );
            let mut found = methods(&source);
            assert_eq!(found.len(), 2);
            assert!(found.pop().unwrap().projection.is_err());
            let m = found.pop().unwrap();
            assert_eq!(m.name, "Account::balance");
            assert_eq!(&source[m.range], method);
            let p = m.projection.unwrap();
            assert_eq!(p.definition, definition);
            assert_eq!(p.implementation, format!("impl Account {{\n{body}\n}}"));
            assert_eq!(p.mode, Mode::Contracts);
            assert_eq!(p.target.arity, 2);
            assert!(p.wrapper.contains("verificable_out == verificable_field0"));
            assert!(p.wrapper.contains("active: verificable_field1"));
        }
    }

    #[test]
    fn mutable_result_and_all_final_fields_are_observed_after_the_call() {
        let body = "pub fn set(&mut self, x: u32) -> u32 { let old = self.balance; self.balance = x; old }";
        let p = one(&format!(
            "pub struct Account {{ pub balance: u32, pub id: u16, active: bool }}
            #[hax_lib::attributes] impl Account {{
                #[hax_lib::requires(self.active && (x >= self.balance || x == 0))]
                #[hax_lib::ensures(|r| r == self.balance && future(self).balance == x &&
                    /* r == future(self).id */ future(self).id == self.id && future(self).active)]
                {body}
            }}"
        ));
        assert_eq!(p.implementation, format!("impl Account {{\n{body}\n}}"));
        assert_eq!(p.mode, Mode::Contracts);
        assert_eq!(p.target.arity, 4);
        assert!(p.target.requires);
        assert!(p.wrapper.contains(
            "#[hax_lib::requires(verificable_field2 && (x >= verificable_field0 || x == 0))]"
        ));
        assert!(
            p.wrapper
                .contains("verificable_out.0 == verificable_field0 && verificable_out.1 == x &&")
        );
        assert!(p.wrapper.contains("/* r == future(self).id */ verificable_out.2 == verificable_field1 && verificable_out.3"));
        assert!(p.wrapper.contains("-> (u32, u32, u16, bool)"));
        assert!(p.wrapper.contains("let verificable_result = verificable_self.set(x);\n    \
            (verificable_result, verificable_self.balance, verificable_self.id, verificable_self.active)"));
    }

    #[test]
    fn unit_writes_and_read_after_write() {
        for output in ["", "-> ()"] {
            let p = one(&format!(
                "struct Count {{ n: u8 }}
                #[hax_lib::attributes] impl Count {{
                    #[hax_lib::requires(self.n < 255)]
                    #[hax_lib::ensures(|_| future(self).n == self.n + 1)]
                    fn bump(&mut self) {output} {{ self.n += 1; }}
                }}"
            ));
            assert!(
                p.wrapper
                    .contains("|verificable_out| verificable_out.1 == verificable_field0 + 1")
            );
            assert!(p.wrapper.contains("-> ((), u8)"));
            assert!(p.wrapper.contains("verificable_self.bump();"));
        }
        let p = one("struct Count { n: u8 } impl Count {
            fn bump(&mut self) -> u8 { if self.n < 255 { self.n += 1; } self.n }
        }");
        assert_eq!(p.mode, Mode::PanicFreedom);
        assert!(p.wrapper.contains("-> (u8, u8)"));
        assert!(
            p.wrapper
                .contains("(verificable_result, verificable_self.n)")
        );
    }

    #[test]
    fn getter_keeps_nested_enums_derives_const_and_the_whole_receiver() {
        let derives = "#[derive(Debug, Copy, Clone, PartialEq, Eq)]";
        let item = format!("{derives}\nstruct Entry {{ n: u32, kind: Kind, fallback: Limit }}");
        let kind =
            format!("{derives}\nenum Kind {{ Fixed, Timed {{ limit: Limit }}, Repeated(Limit) }}");
        let limit = format!("{derives}\npub enum Limit {{ Bounded(u32), Unlimited }}");
        let body = "const fn n(&self) -> u32 { self.n }";
        let p = one(&format!(
            "\u{feff}// 🦀\r\nuse remote::Unrelated;\n{item}\n{kind}\nimpl Entry {{ {body} }}\n{limit}"
        ));
        assert_eq!(p.definition, item);
        assert_eq!(
            p.dependencies,
            [("Limit".into(), limit), ("Kind".into(), kind)]
        );
        assert_eq!(p.implementation, format!("impl Entry {{\n{body}\n}}"));
        assert_eq!(p.target.arity, 1);
        assert_eq!(p.mode, Mode::PanicFreedom);
        assert_eq!(
            p.wrapper,
            "#[hax_lib::ensures(|verificable_out| true)]\n\
            pub(crate) fn verificable_method_456e747279_n(verificable_self: Entry) -> u32 {\n    \
            verificable_self.n()\n}"
        );
    }

    #[test]
    fn shared_enum_definitions_and_getter_names_are_unambiguous() {
        let source = "enum State { Full, Empty }
            pub struct A { flag: bool, state: State }
            struct B { state: State, flag: bool }
            #[hax_lib::attributes] impl A {
                #[hax_lib::ensures(|r| r == self.flag)] pub fn flag(&self) -> bool { self.flag }
            }
            impl B { fn flag(&self) -> bool { self.flag } }";
        let mut found = methods(source);
        let b = found.pop().unwrap();
        let a = found.pop().unwrap();
        assert_eq!(a.name, "A::flag");
        assert_eq!(b.name, "B::flag");
        let a = a.projection.unwrap();
        let b = b.projection.unwrap();
        assert_eq!(a.dependencies, b.dependencies);
        assert_eq!(a.dependencies.len(), 1);
        assert_eq!(a.mode, Mode::Contracts);
        assert!(
            a.wrapper
                .contains("verificable_out == verificable_self.flag")
        );
        assert!(
            a.wrapper
                .contains("pub fn verificable_method_41_flag(verificable_self: A)")
        );
        assert!(
            b.wrapper
                .contains("fn verificable_method_42_flag(verificable_self: B)")
        );
    }

    #[test]
    fn never_converts_unknown_ambiguous_or_recursive_state_to_scalars() {
        for (definition, reason) in [
            ("enum State {}", "nonempty"),
            ("enum State<T> { Value(T) }", "generic"),
            ("enum State { On = 1, Off }", "variant"),
            ("enum State { On, On }", "variant"),
            ("enum State { A { n: u8, n: u8 } }", "duplicate field"),
            (
                "enum State { On, Off } enum State { Other }",
                "duplicate enum",
            ),
            ("enum State { On } type State = u8;", "duplicate enum"),
            ("enum State { A(Next) } enum Next { B(State) }", "cyclic"),
            (
                "enum State { A(Other) } struct Other { n: u32 }",
                "local enum",
            ),
            ("enum State { A(&'static u32) }", "references"),
            ("enum State { A(Vec<u8>) }", "local enum"),
            ("enum State { A(Unknown) }", "local enum"),
            ("#[cfg(test)] enum State { A }", "cfg"),
            ("enum State { #[cfg(test)] A }", "variant"),
            ("enum State { A(#[cfg(test)] u8) }", "cfg"),
            ("#[derive(Custom)] enum State { A }", "derive"),
            ("#[derive(some::Debug)] enum State { A }", "derive"),
            (
                "use other::Fake as Debug; #[derive(Debug)] enum State { A }",
                "shadowed",
            ),
            ("use other::{A as State}; enum State { A }", "ambiguous"),
            ("use imported::*; enum State { A }", "globs"),
            ("type u32 = u8; enum State { A }", "shadowed"),
            (
                "use other::contracts as hax_lib; enum State { A }",
                "shadowed",
            ),
            (
                "#[macro_use] extern crate other; enum State { A }",
                "macro imports",
            ),
        ] {
            reject(
                &format!(
                    "{definition} struct S {{ n: u32, state: State }}
                impl S {{ fn n(&self) -> u32 {{ self.n }} }}"
                ),
                reason,
            );
        }
    }

    #[test]
    fn enum_receivers_only_expose_direct_shared_scalar_getters() {
        for method in [
            "fn get(&mut self) -> u32 { self.n }",
            "fn get(&self) -> u32 { self.n + 1 }",
            "fn get(&self) -> u32 { self.state }",
            "fn get(&self) -> &u32 { &self.n }",
            "fn get(&self, x: u32) -> u32 { self.n }",
            "fn get(&self) -> u32 { self.other.n }",
            "fn get(&self) -> u32 { self.call() }",
            "fn get(&self) -> u8 { self.n }",
            "fn set(&mut self, x: u32) { self.n = x; }",
        ] {
            let source =
                format!("enum E {{ A, B }} struct S {{ state: E, n: u32 }} impl S {{ {method} }}");
            assert!(methods(&source)[0].projection.is_err(), "{method}");
        }
    }

    #[test]
    fn associated_functions_have_no_receiver_state() {
        let p = one(
            "struct Sensor { value: u32 } #[hax_lib::attributes] impl Sensor {
            #[hax_lib::ensures(|accepted| accepted == (minimum <= value))]
            fn valid(minimum: u32, value: u32) -> bool { value >= minimum }
        }",
        );
        assert_eq!(p.target.arity, 2);
        assert!(p.wrapper.contains("Sensor::valid(minimum, value)"));
        assert!(p.wrapper.contains("verificable_out == (minimum <= value)"));
        assert!(!p.wrapper.contains("verificable_self"));
    }

    #[test]
    fn generated_names_cannot_capture_fields_arguments_results_or_locals() {
        let p = one("fn verificable_method_41_change(x: u8) -> u8 { x }
            struct A { verificable_out: u8, r: u8 }
            #[hax_lib::attributes] impl A {
                #[hax_lib::ensures(|r| r == future(self).r && self.r == verificable_field0
                    && self.verificable_out == verificable_out)]
                fn change(&mut self, verificable_field0: u8, verificable_out: u8) -> u8 {
                    let r = verificable_out;
                    let verificable_self = self.r;
                    self.r = r;
                    self.r
                }
            }");
        assert_ne!(p.target.name, "verificable_method_41_change");
        assert!(p.wrapper.contains(
            "verificable__out.0 == verificable__out.2 && verificable__field1 == verificable_field0"
        ));
        assert!(p.wrapper.contains("verificable__field0 == verificable_out"));
        assert!(
            p.wrapper
                .contains("verificable__self.change(verificable_field0, verificable_out)")
        );
        assert!(p.implementation.contains("let verificable_self = self.r;"));
    }

    #[test]
    fn duplicate_methods_are_rejected_on_both_sides_but_owners_are_distinct() {
        let source = "struct A { x: u32 } struct B { x: u32 }
            impl A { fn get(&self) -> u32 { self.x } }
            impl B { fn get(&self) -> u32 { self.x } }";
        let mut found = methods(source);
        let b = found.pop().unwrap();
        let a = found.pop().unwrap();
        assert_eq!(a.name, "A::get");
        assert_eq!(b.name, "B::get");
        assert_ne!(
            a.projection.unwrap().target.name,
            b.projection.unwrap().target.name
        );
        reject(&source.replace("impl B", "impl A"), "duplicate method");
        reject(
            &source
                .replace("impl B", "impl A")
                .replace("fn get", "fn r#get"),
            "duplicate method",
        );
        reject(
            "struct A { x: u8 } struct A { y: u8 } impl A { fn get(&self) -> u8 { self.x } }",
            "duplicate struct",
        );
    }

    #[test]
    fn rejects_unsupported_state_and_borrows() {
        for (definition, reason) in [
            ("type A = B;", "same file"),
            ("struct A(u8);", "named"),
            ("struct A { x: u8, x: u8 }", "duplicate field"),
            ("struct A { x: u8, ignored: &'static u32 }", "references"),
            ("struct A { x: u8, ignored: Other }", "aliases"),
            ("struct A { #[cfg(test)] x: u8 }", "cfg"),
            ("#[cfg(test)] struct A { x: u8 }", "cfg"),
            ("struct A<T> { x: T }", "non-generic"),
        ] {
            reject(
                &format!("{definition} impl A {{ fn get(&self) -> u8 {{ self.x }} }}"),
                reason,
            );
        }
        for (item, reason) in [
            ("fn read(self) -> u8 { self.x }", "&self"),
            ("fn read(self: &Self) -> u8 { self.x }", "&self"),
            ("fn read(&self) -> &u8 { &self.x }", "references"),
            ("fn read(&self, y: &u8) -> u8 { *y }", "references"),
            ("fn read(&self) -> u8 { let y = &self.x; *y }", "references"),
            (
                "fn read(&mut self) { let alias = self; alias.x = 0; }",
                "binding self",
            ),
            ("fn read(&self) -> u8 { self.other() }", "calls"),
            ("fn read(&self) -> u8 { unknown(self.x) }", "calls"),
            ("fn read(&self) -> u8 { self.unknown }", "unknown"),
            ("fn read(&self) -> u8 { self.x = 0; self.x }", "writes"),
            (
                "fn read(&self) -> u8 { { let y = self.x; } y }",
                "binding y",
            ),
            ("fn read<T>(&self) -> u8 { self.x }", "generic"),
            ("#[cfg(any())] fn read(&self) -> u8 { self.x }", "cfg"),
        ] {
            reject(&format!("struct A {{ x: u8 }} impl A {{ {item} }}"), reason);
        }
        for (header, reason) in [
            ("impl T for A", "trait"),
            ("impl<T> A", "generic"),
            ("#[cfg(test)] impl A", "cfg"),
        ] {
            reject(
                &format!("struct A {{ x: u8 }} {header} {{ fn get(&self) -> u8 {{ self.x }} }}"),
                reason,
            );
        }
    }

    #[test]
    fn never_drops_or_weakens_an_untranslatable_contract() {
        for (attr, reason) in [
            ("#[hax_lib::requires(true)]", "ensures"),
            ("#[hax_lib::ensures(|x| true)]", "shadows"),
            ("#[hax_lib::ensures(|r| r)]", "incompatible"),
            ("#[hax_lib::ensures(|r| r == 0u32)]", "incompatible"),
            ("#[hax_lib::ensures(|r| r == y)]", "binding y"),
            ("#[hax_lib::ensures(|r| r == self.missing)]", "unknown"),
            ("#[hax_lib::ensures(|r| r == future(x).n)]", "future"),
            ("#[hax_lib::ensures(|r| r == future(&self).n)]", "future"),
            (
                "#[hax_lib::ensures(|future| future(self).n == x)]",
                "shadows",
            ),
            ("#[hax_lib::ensures(|r| good(r))]", "calls"),
            ("#[hax_lib::ensures(|r| { self.n = 0; true })]", "pure"),
            ("#[hax_lib::ensures(|r| { let r = x; r == x })]", "pure"),
            (
                "#[hax_lib::ensures(|r| true)] #[hax_lib::ensures(|r| false)]",
                "duplicate",
            ),
            (
                "#[hax_lib::requires(future(self).n == x)] #[hax_lib::ensures(|r| true)]",
                "only valid",
            ),
            ("#[hax_lib::ensures(|r, s| true)]", "closure"),
            ("#[hax_lib::ensures(|r|)]", "invalid"),
            ("#[other::ensures(|r| true)]", "unsupported"),
        ] {
            reject(
                &format!(
                    "struct A {{ n: u8 }} #[hax_lib::attributes] impl A {{
                {attr} fn set(&mut self, x: u8) -> u8 {{ self.n = x; self.n }} }}"
                ),
                reason,
            );
        }
        reject(
            "struct A { n: u8 } impl A { #[hax_lib::ensures(|r| true)] fn f(&self) -> u8 { self.n } }",
            "attributes",
        );
        reject(
            "struct A { n: u8 } #[hax_lib::attributes] impl A {
            #[hax_lib::ensures(|r| future(self).n == r)] fn f(&self) -> u8 { self.n } }",
            "only valid",
        );
    }
}
