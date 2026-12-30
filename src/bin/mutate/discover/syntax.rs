//! Bind a list entry to a Rust node. Only enter ordinary implementation
//! bodies, never their signatures, attributes, tests or nested item definitions.
use super::hash;
use super::listing::{Listed, Position, Span};
use proc_macro2::Span as RustSpan;
use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
};
use syn::{
    Attribute, Block, Item, Signature,
    spanned::Spanned,
    visit::{self, Visit},
};

impl From<proc_macro2::LineColumn> for Position {
    fn from(p: proc_macro2::LineColumn) -> Self {
        Self {
            line: p.line,
            column: p.column + 1,
        }
    }
}

impl Span {
    fn between(first: RustSpan, last: RustSpan) -> Self {
        Self {
            start: first.start().into(),
            end: last.end().into(),
        }
    }
}

#[derive(Default)]
pub(super) struct Index {
    functions: HashMap<Span, Function>,
    pub modules: BTreeSet<String>,
}

struct Function {
    name: String,
    output: String,
    digest: [u8; 32],
    body: Body,
}

fn ordinary(attrs: &[Attribute]) -> bool {
    attrs.iter().all(|attr| {
        let path = attr.path();
        if let Some(id) = path.get_ident() {
            return matches!(
                id.to_string().as_str(),
                "doc"
                    | "allow"
                    | "warn"
                    | "expect"
                    | "deny"
                    | "forbid"
                    | "inline"
                    | "cold"
                    | "must_use"
                    | "deprecated"
                    | "track_caller"
                    | "no_std"
            );
        }
        path.segments.len() == 2
            && matches!(
                (
                    path.segments[0].ident.to_string().as_str(),
                    path.segments[1].ident.to_string().as_str()
                ),
                ("hax_lib", "requires" | "ensures" | "attributes") | ("rustfmt", "skip")
            )
    })
}

fn compact(s: &str) -> String {
    let word = |c: char| c.is_alphanumeric() || c == '_';
    let mut result = String::new();
    for part in s.split_whitespace() {
        if result.ends_with(word) && part.starts_with(word) {
            result.push(' ');
        }
        result.push_str(part);
    }
    result
}

impl Index {
    pub(super) fn parse(text: &str) -> Result<Self, &'static str> {
        verificable::check_source_limits(text)
            .map_err(|_| "unsupported Rust source or input limits")?;
        let file = syn::parse_str::<syn::File>(text).map_err(|_| "cannot parse Rust source")?;
        if !ordinary(&file.attrs) {
            return Err("conditional, test or unsupported crate attribute");
        }
        let mut index = Self::default();
        index.items(text, &file.items, "", [0; 32]);
        Ok(index)
    }

    fn items(&mut self, text: &str, items: &[Item], prefix: &str, context: [u8; 32]) {
        for item in items {
            let header = |brace: &syn::token::Brace| {
                let range = item.span().byte_range().start..brace.span.open().byte_range().end;
                hash(&[&context, text[range].replace("\r\n", "\n").as_bytes()])
            };
            match item {
                Item::Fn(f) if ordinary(&f.attrs) => {
                    self.function(text, prefix, context, f.span(), &f.sig, &f.block)
                }
                Item::Mod(m) if ordinary(&m.attrs) => {
                    let ident = m.ident.to_string();
                    let name = ident.trim_start_matches("r#");
                    if matches!(name, "test" | "tests" | "benches") {
                        continue;
                    }
                    let path = format!("{prefix}{name}");
                    if let Some((brace, children)) = &m.content {
                        self.items(text, children, &format!("{path}::"), header(brace));
                    } else {
                        self.modules.insert(path.replace("::", "/"));
                    }
                }
                Item::Impl(i) if ordinary(&i.attrs) && i.unsafety.is_none() => {
                    let ty = &text[i.self_ty.span().byte_range()];
                    let ty = if let Some((path, _)) = &i.trait_ {
                        format!("<impl {} for {ty}>", &text[path.span().byte_range()])
                    } else {
                        ty.to_owned()
                    };
                    let prefix = format!("{prefix}{ty}::");
                    let context = header(&i.brace_token);
                    for method in &i.items {
                        if let syn::ImplItem::Fn(f) = method
                            && ordinary(&f.attrs)
                        {
                            self.function(text, &prefix, context, f.span(), &f.sig, &f.block);
                        }
                    }
                }
                Item::Trait(t) if ordinary(&t.attrs) && t.unsafety.is_none() => {
                    let prefix = format!("{prefix}{}::", t.ident);
                    let context = header(&t.brace_token);
                    for method in &t.items {
                        if let syn::TraitItem::Fn(f) = method
                            && ordinary(&f.attrs)
                            && let Some(block) = &f.default
                        {
                            self.function(text, &prefix, context, f.span(), &f.sig, block);
                        }
                    }
                }
                _ => {}
            }
        }
    }

    fn function(
        &mut self,
        text: &str,
        prefix: &str,
        context: [u8; 32],
        span: RustSpan,
        sig: &Signature,
        block: &Block,
    ) {
        let (Some(first), Some(last)) = (block.stmts.first(), block.stmts.last()) else {
            return;
        };
        if !matches!(sig.safety, syn::Safety::Default)
            || sig
                .ident
                .to_string()
                .starts_with("verificable_generalized_")
        {
            return;
        }
        let mut body = Body::default();
        body.record("FnValue", first.span(), last.span());
        body.visit_block(block);
        let output = match sig.output {
            syn::ReturnType::Default => String::new(),
            _ => compact(&text[sig.output.span().byte_range()]),
        };
        self.functions.insert(
            Span::between(span, span),
            Function {
                name: compact(&format!("{prefix}{}", sig.ident)),
                output,
                digest: hash(&[
                    &context,
                    text[span.byte_range()].replace("\r\n", "\n").as_bytes(),
                ]),
                body,
            },
        );
    }

    pub(super) fn resolve(&self, row: &Listed) -> Result<(Range<usize>, [u8; 32]), &'static str> {
        let f = row
            .function
            .as_ref()
            .ok_or("outside a function implementation")?;
        let owner = self.functions.get(&f.span).ok_or(
            "not an eligible production function (test, conditional, unsupported or stale)",
        )?;
        if compact(&f.function_name) != owner.name || compact(&f.return_type) != owner.output {
            return Err("function metadata does not match the Rust declaration");
        }
        if owner.body.conditional {
            return Err("function contains conditional or attributed statements");
        }
        let (genre, range) = owner
            .body
            .sites
            .get(&row.span)
            .ok_or("range does not match an implementation node")?;
        if row.genre != *genre {
            return Err("unsupported genre or mismatched Rust node");
        }
        if owner.body.protected.range(range.clone()).next().is_some() {
            return Err("edit would remove a macro or nested item");
        }
        Ok((range.clone(), owner.digest))
    }
}

#[derive(Default)]
struct Body {
    sites: HashMap<Span, (&'static str, Range<usize>)>,
    protected: BTreeSet<usize>,
    conditional: bool,
}

impl Body {
    fn record(&mut self, genre: &'static str, first: RustSpan, last: RustSpan) {
        self.sites.insert(
            Span::between(first, last),
            (genre, first.byte_range().start..last.byte_range().end),
        );
    }
}

impl<'ast> Visit<'ast> for Body {
    fn visit_item(&mut self, item: &'ast Item) {
        self.protected.insert(item.span().byte_range().start);
    }

    fn visit_macro(&mut self, mac: &'ast syn::Macro) {
        self.protected.insert(mac.span().byte_range().start);
        self.conditional |= mac.path.is_ident("cfg");
    }

    fn visit_attribute(&mut self, _: &'ast Attribute) {
        self.conditional = true;
    }

    fn visit_expr_binary(&mut self, node: &'ast syn::ExprBinary) {
        self.record("BinaryOperator", node.op.span(), node.op.span());
        visit::visit_expr_binary(self, node);
    }

    fn visit_expr_unary(&mut self, node: &'ast syn::ExprUnary) {
        self.record("UnaryOperator", node.op.span(), node.op.span());
        visit::visit_expr_unary(self, node);
    }

    fn visit_expr_match(&mut self, node: &'ast syn::ExprMatch) {
        let wildcard = |arm: &syn::Arm| matches!(arm.pat, syn::Pat::Wild(_));
        let fallback = node.arms.iter().any(wildcard);
        for arm in &node.arms {
            if let syn::Pat::Guard(p) = &arm.pat {
                self.record("MatchArmGuard", p.guard.span(), p.guard.span());
            } else if fallback && !wildcard(arm) {
                self.record("MatchArm", arm.span(), arm.span());
            }
        }
        visit::visit_expr_match(self, node);
    }

    fn visit_expr_struct(&mut self, node: &'ast syn::ExprStruct) {
        if node.rest.is_some() {
            for pair in node.fields.pairs() {
                let field = pair.value();
                if let syn::Member::Named(_) = field.member
                    && let Some(comma) = pair.punct()
                {
                    self.record("StructField", field.span(), comma.span());
                }
            }
        }
        visit::visit_expr_struct(self, node);
    }
}
