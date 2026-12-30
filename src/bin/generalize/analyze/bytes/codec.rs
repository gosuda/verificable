//! Restrict the extra calls to local buffer transformations. A matching
//! assertion alone cannot justify running arbitrary helpers on more inputs.
use super::super::{Context, plain, scalar, text};
use syn::{
    Expr, FnArg, Item, ItemFn, Lit, Pat, Path, ReturnType, Type, UseTree,
    visit::{self, Visit},
};

fn signature(f: &ItemFn, code: &str, input: &str, output: &str) -> Option<String> {
    if !plain(f)
        || f.sig.inputs.len() != 1
        || f.attrs.iter().any(|a| {
            ![
                "doc", "inline", "must_use", "allow", "warn", "deny", "forbid",
            ]
            .iter()
            .any(|n| a.path().is_ident(n))
        })
    {
        return None;
    }
    let FnArg::Typed(arg) = f.sig.inputs.first()? else {
        return None;
    };
    let ReturnType::Type(_, out) = &f.sig.output else {
        return None;
    };
    let spelling = |ty: &Type| text(code, ty).split_whitespace().collect::<String>();
    if !arg.attrs.is_empty() || spelling(&arg.ty) != input || spelling(out) != output {
        return None;
    }
    scalar::binding(&arg.pat)
}

// The example may call to_vec on an array reference before it coerces
// to a slice. A trait method on the array can take precedence. Accept
// imports of known functions, but never assume an unknown trait is inert.
fn function_imports(cx: &Context<'_>, tree: &UseTree) -> bool {
    match tree {
        UseTree::Path(p) => function_imports(cx, &p.tree),
        UseTree::Group(g) => g.items.iter().all(|t| function_imports(cx, t)),
        UseTree::Name(n) => cx.resolve(&Path::from(n.ident.clone())).is_some(),
        UseTree::Rename(r) => {
            r.rename != "_" && cx.resolve(&Path::from(r.rename.clone())).is_some()
        }
        UseTree::Glob(_) => false,
    }
}

fn self_contained(items: &[Item]) -> bool {
    !items
        .iter()
        .any(|i| matches!(i, Item::Use(_) | Item::Trait(_) | Item::TraitAlias(_)))
}

fn standard_copy(cx: &Context<'_>) -> bool {
    cx.module.items.iter().all(|item| match item {
        Item::Trait(_) | Item::TraitAlias(_) => false,
        Item::Use(u)
            if matches!(&u.tree, UseTree::Path(p) if p.ident == "super"
                && matches!(*p.tree, UseTree::Glob(_)))
                && !cx.module.name.is_empty() =>
        {
            let name = cx
                .module
                .name
                .rsplit_once("::")
                .map_or("", |(parent, _)| parent);
            let mut parents = cx.target.modules.iter().filter(|m| m.name == name);
            parents
                .next()
                .is_some_and(|m| m.hold.is_none() && self_contained(&m.items))
                && parents.next().is_none()
        }
        Item::Use(u) => function_imports(cx, &u.tree),
        _ => true,
    })
}

pub(super) fn supported(cx: &Context<'_>, encoder: &Path, decoder: &Path, wrapper: &str) -> bool {
    if !cx.unshadowed("u8") || !wrapper.is_empty() && !cx.unshadowed(wrapper) || !standard_copy(cx)
    {
        return false;
    }
    let output = match wrapper {
        "Ok" => "Result<Vec<u8>,()>",
        "Some" => "Option<Vec<u8>>",
        _ => "Vec<u8>",
    };
    for (path, input, output) in [(encoder, "&[u8]", "String"), (decoder, "&str", output)] {
        let Some((f, owner)) = cx.definition(path) else {
            return false;
        };
        let Some(arg) = signature(f, owner.code(), input, output) else {
            return false;
        };
        if !self_contained(&owner.module.items)
            || ![
                "u8", "str", "char", "usize", "String", "Vec", "Result", "Option", "Ok", "Err",
                "Some", "None",
            ]
            .iter()
            .all(|id| owner.unshadowed(id))
            || !body(&owner, f, arg, true)
        {
            return false;
        }
    }
    true
}

fn body(cx: &Context<'_>, f: &ItemFn, arg: String, allow_helper: bool) -> bool {
    let mut check = BufferCode {
        cx,
        names: vec![arg],
        allow_helper,
        supported: true,
    };
    check.visit_block(&f.block);
    check.supported
}

struct BufferCode<'cx, 'a> {
    cx: &'cx Context<'a>,
    names: Vec<String>,
    allow_helper: bool,
    supported: bool,
}

impl BufferCode<'_, '_> {
    fn call(&self, path: &Path) -> bool {
        if path.leading_colon.is_some() || path.segments.iter().any(|s| !s.arguments.is_empty()) {
            return false;
        }
        if let Some(id) = path.get_ident() {
            if matches!(id.to_string().as_str(), "Ok" | "Some" | "Err") {
                return true;
            }
            // One leaf lookup, e.g. a byte-to-digit match returning Option.
            // Never follow recursive calls or a helper imported from elsewhere.
            if self.allow_helper
                && !self.names.contains(&id.to_string())
                && let Some((f, code)) = self.cx.resolve(path)
                && let Some(arg) = signature(f, code, "u8", "Option<u8>")
            {
                return body(self.cx, f, arg, false);
            }
            return false;
        }
        if path.segments.len() != 2 {
            return false;
        }
        matches!(
            (
                path.segments[0].ident.to_string().as_str(),
                path.segments[1].ident.to_string().as_str()
            ),
            ("Vec" | "String", "new" | "with_capacity") | ("usize" | "char" | "u8", "from")
        )
    }

    fn value(&self, id: &syn::Ident) -> bool {
        id == "None"
            || self.names.contains(&id.to_string())
            || self.cx.module.items.iter().any(|i| {
                matches!(i, Item::Const(c) if c.ident == *id && c.attrs.is_empty()
                && matches!(&*c.expr, Expr::Lit(b) if matches!(b.lit, Lit::ByteStr(_))))
            })
    }
}

impl<'ast> Visit<'ast> for BufferCode<'_, '_> {
    // Initializers see the outer binding, e.g. let Some(digit) = digit(b).
    fn visit_local(&mut self, local: &'ast syn::Local) {
        if !local.attrs.is_empty() || local.modifiers.require_empty().is_err() {
            self.supported = false;
        }
        if let Some(init) = &local.init {
            self.visit_local_init(init);
        }
        self.visit_pat(&local.pat);
    }

    fn visit_block(&mut self, block: &'ast syn::Block) {
        let scope = self.names.len();
        visit::visit_block(self, block);
        self.names.truncate(scope);
    }

    fn visit_expr_for_loop(&mut self, node: &'ast syn::ExprForLoop) {
        self.supported &= node.attrs.is_empty();
        self.visit_expr(&node.expr);
        let scope = self.names.len();
        self.visit_pat(&node.pat);
        self.visit_block(&node.body);
        self.names.truncate(scope);
    }

    fn visit_arm(&mut self, arm: &'ast syn::Arm) {
        let scope = self.names.len();
        visit::visit_arm(self, arm);
        self.names.truncate(scope);
    }

    fn visit_expr_closure(&mut self, c: &'ast syn::ExprClosure) {
        let scope = self.names.len();
        visit::visit_expr_closure(self, c);
        self.names.truncate(scope);
    }

    fn visit_item(&mut self, _: &Item) {
        self.supported = false;
    }
    fn visit_macro(&mut self, _: &syn::Macro) {
        self.supported = false;
    }
    fn visit_attribute(&mut self, _: &syn::Attribute) {
        self.supported = false;
    }

    fn visit_pat(&mut self, pat: &'ast Pat) {
        match pat {
            Pat::Ident(p) => {
                self.names.push(p.ident.to_string());
            }
            Pat::Tuple(_) | Pat::Reference(_) | Pat::Range(_) | Pat::Lit(_) | Pat::Wild(_) => {}
            Pat::TupleStruct(p) if p.path.is_ident("Some") => {}
            _ => self.supported = false,
        }
        visit::visit_pat(self, pat);
    }

    fn visit_expr(&mut self, expr: &'ast Expr) {
        match expr {
            Expr::Binary(_)
            | Expr::Block(_)
            | Expr::Closure(_)
            | Expr::Field(_)
            | Expr::ForLoop(_)
            | Expr::If(_)
            | Expr::Index(_)
            | Expr::Lit(_)
            | Expr::Match(_)
            | Expr::Paren(_)
            | Expr::Reference(_)
            | Expr::Return(_)
            | Expr::Tuple(_)
            | Expr::Unary(_) => {}
            Expr::Path(p)
                if p.qself.is_none() && p.path.get_ident().is_some_and(|id| self.value(id)) => {}
            Expr::Call(c) if matches!(&*c.func, Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none() && self.call(&p.path)) =>
            {
                self.supported &= c.attrs.is_empty();
                for arg in &c.args {
                    self.visit_expr(arg);
                }
                return;
            }
            Expr::MethodCall(m)
                if matches!(
                    m.method.to_string().as_str(),
                    "len"
                        | "is_empty"
                        | "is_multiple_of"
                        | "as_bytes"
                        | "as_slice"
                        | "chunks"
                        | "as_chunks"
                        | "iter"
                        | "enumerate"
                        | "div_ceil"
                        | "get"
                        | "copied"
                        | "unwrap_or"
                        | "is_some_and"
                        | "push"
                        | "to_vec"
                ) => {}
            _ => {
                self.supported = false;
                return;
            }
        }
        visit::visit_expr(self, expr);
    }
}
