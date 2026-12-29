//! Accept a closed subset before copying any of the worker into the harness.
//! rustc also checks the original, including types, lifetimes and Send.
use super::{Input, Operation, Site};
use crate::{
    Error, guard,
    testing::{mentions, types::Types},
};
use std::collections::BTreeSet;
use syn::{
    Block, Expr, ExprMethodCall, FnArg, Ident, Item, ItemFn, Lit, Pat, ReturnType, Stmt, Type,
    spanned::Spanned,
    visit::{self, Visit},
};

const ATOMIC: &str = "std::sync::atomic::AtomicU64";
const MUTEX: &str = "std::sync::Mutex";
const ORDER: &str = "std::sync::atomic::Ordering::SeqCst";

fn unsupported(why: &str) -> Error {
    Error::Input(format!("thread model: {why}"))
}

fn binding(pat: &Pat) -> Option<&Ident> {
    match pat {
        Pat::Ident(p) if p.by_ref.is_none() && p.subpat.is_none() => Some(&p.ident),
        _ => None,
    }
}

fn name(expr: &Expr) -> Option<&Ident> {
    match expr {
        Expr::Path(p) if p.qself.is_none() => p.path.get_ident(),
        _ => None,
    }
}

fn path(types: &Types, expr: &Expr) -> String {
    match expr {
        Expr::Path(p) if p.qself.is_none() => types.path(&p.path).join("::"),
        _ => String::new(),
    }
}

fn number(expr: &Expr) -> Result<u64, Error> {
    if let Expr::Lit(lit) = expr
        && let Lit::Int(n) = &lit.lit
        && matches!(n.suffix(), "" | "u64")
    {
        return Ok(n.base10_parse()?);
    }
    Err(unsupported("expected a literal u64"))
}

// Attributes can remove an operation. Macros can hide one. The injected
// parameter has a reserved name so the worker cannot shadow or read it.
#[derive(Default)]
struct Syntax(bool);

impl<'a> Visit<'a> for Syntax {
    fn visit_attribute(&mut self, _: &'a syn::Attribute) {
        self.0 = true;
    }
    fn visit_macro(&mut self, _: &'a syn::Macro) {
        self.0 = true;
    }
    fn visit_ident(&mut self, id: &'a Ident) {
        self.0 |= id == "__verificable_site" || id.to_string().starts_with("r#");
    }
}

pub(super) struct Converted {
    pub source: String,
    pub sites: Vec<Site>,
    pub input: Input,
    pub main: bool,
}

pub(super) fn convert(text: &str) -> Result<Converted, Error> {
    guard::source(text)?;
    let file = syn::parse_file(text)?;
    let mut syntax = Syntax::default();
    syntax.visit_file(&file);
    if syntax.0
        || file.shebang.is_some()
        || file.frontmatter.is_some()
        || text.starts_with('\u{feff}')
    {
        return Err(unsupported(
            "attributes, macros, raw or reserved names and file headers are unsupported",
        ));
    }
    let mut imports = Vec::new();
    let mut functions = Vec::new();
    for item in &file.items {
        match item {
            Item::Use(u) => mentions::imports(&u.tree, &[], &mut imports),
            Item::Fn(f)
                if f.sig.generics.params.is_empty()
                    && f.sig.generics.where_clause.is_none()
                    && f.sig.asyncness.is_none()
                    && f.sig.constness.is_none()
                    && matches!(f.sig.safety, syn::Safety::Default)
                    && f.sig.abi.is_none()
                    && f.sig.variadic.is_none() =>
            {
                functions.push(f)
            }
            _ => {
                return Err(unsupported(
                    "only standard imports and two ordinary functions are supported",
                ));
            }
        }
    }
    let mut uses = String::new();
    for import in imports {
        if import.name != import.path.last().cloned()
            || !matches!(
                import.path.join("::").as_str(),
                ATOMIC
                    | MUTEX
                    | ORDER
                    | "std::thread"
                    | "std::thread::scope"
                    | "std::sync::atomic::Ordering"
            )
        {
            return Err(unsupported("unsupported import, alias or glob"));
        }
        uses.push_str(&import.declaration());
    }
    functions.sort_by_key(|f| f.sig.inputs.len());
    let &[scenario, worker] = functions.as_slice() else {
        return Err(unsupported("expected a scenario and one worker function"));
    };
    let types = Types::new(text, &file.items);
    let (shared, storage) = receiver(&types, worker)?;
    let (initial, calls) = spawns(&types, scenario, worker, &storage)?;
    let mut body = Body {
        types: &types,
        shared,
        mutex: storage == MUTEX,
        sites: Vec::new(),
        error: None,
    };
    body.visit_block(&worker.block);
    if let Some(reason) = body.error {
        return Err(unsupported(reason));
    }
    if body.sites.is_empty() || body.mutex && body.sites.len() != 1 {
        return Err(unsupported(
            "expected atomic operations or exactly one lock",
        ));
    }

    // Insert a suspension immediately before the operation. Keep the original
    // comparison, arithmetic, returns, branches and retry logic in rustc.
    // A bare block can end a statement and is invalid before a let-else.
    let start = worker.sig.fn_token.span.byte_range().start;
    let mut cursor = worker.sig.paren_token.span.open().byte_range().end;
    let mut code = text[start..cursor].to_owned();
    code.push_str("__verificable_site: &::std::cell::Cell<usize>, ");
    body.sites.sort_by_key(|s| s.range.start);
    for (i, site) in body.sites.iter().enumerate() {
        code.push_str(&text[cursor..site.range.start]);
        code.push_str(&format!(
            "({{ crate::pause(__verificable_site, {i}).await; "
        ));
        code.push_str(&text[site.range.clone()]);
        code.push_str("})");
        cursor = site.range.end;
    }
    code.push_str(&text[cursor..worker.span().byte_range().end]);
    let (ty, read) = if body.mutex {
        (
            "::std::sync::Mutex<u64>",
            "*value.lock().unwrap_or_else(|e| e.into_inner())",
        )
    } else {
        (
            "::std::sync::atomic::AtomicU64",
            "value.load(::std::sync::atomic::Ordering::SeqCst)",
        )
    };
    let name = &worker.sig.ident;
    Ok(Converted {
        main: scenario.sig.ident == "main",
        sites: body.sites,
        source: format!(
            "mod worker {{ {uses} pub(super) async {code} }}
             type Shared = {ty};
             fn read(value: &Shared) -> u64 {{ {read} }}
             fn start() -> Threads {{ configured({initial}, &{calls:?}) }}
             fn configured(initial: u64, amounts: &[u64]) -> Threads {{
                 let state = Rc::new(State {{ site: Cell::new(0), value: Shared::new(initial) }});
                 let calls = amounts.iter().map(|&amount| -> Call {{
                     let state = state.clone();
                     Box::pin(async move {{
                         worker::{name}(&state.site, &state.value, amount).await
                     }})
                 }}).collect();
                 Threads::new(state, calls)
             }}"
        ),
        input: Input {
            initial,
            amounts: calls,
        },
    })
}

fn receiver<'a>(types: &Types, worker: &'a ItemFn) -> Result<(&'a Ident, String), Error> {
    let sig = &worker.sig;
    let invalid =
        || unsupported("worker must take &AtomicU64 or &Mutex<u64> and a u64 and return bool");
    let primitive = |ty: &Type, name| matches!(ty, Type::Path(p) if p.path.is_ident(name));
    if sig.inputs.len() != 2
        || !matches!(&sig.inputs[1], FnArg::Typed(p) if primitive(&p.ty, "u64") && binding(&p.pat).is_some())
        || !matches!(&sig.output, ReturnType::Type(_, ty) if primitive(ty, "bool"))
    {
        return Err(invalid());
    }
    let FnArg::Typed(arg) = &sig.inputs[0] else {
        return Err(invalid());
    };
    let Type::Reference(r) = &*arg.ty else {
        return Err(invalid());
    };
    let Type::Path(p) = &*r.elem else {
        return Err(invalid());
    };
    let storage = types.path(&p.path).join("::");
    if r.mutability.is_some() || p.qself.is_some() || !matches!(storage.as_str(), ATOMIC | MUTEX) {
        return Err(invalid());
    }
    if storage == MUTEX {
        let args = &p.path.segments.last().unwrap().arguments;
        if !matches!(args, syn::PathArguments::AngleBracketed(a) if a.args.len() == 1
            && matches!(&a.args[0], syn::GenericArgument::Type(ty) if primitive(ty, "u64")))
        {
            return Err(invalid());
        }
    }
    Ok((binding(&arg.pat).ok_or_else(invalid)?, storage))
}

fn local(stmt: &Stmt) -> Option<(&Ident, &Expr)> {
    let Stmt::Local(l) = stmt else { return None };
    let init = l.init.as_ref()?;
    init.diverge
        .is_none()
        .then_some((binding(&l.pat)?, &*init.expr))
}

fn spawns(
    types: &Types,
    scenario: &ItemFn,
    worker: &ItemFn,
    storage: &str,
) -> Result<(u64, Vec<u64>), Error> {
    let shape = || unsupported("expected one shared constructor followed by thread::scope");
    let [init, Stmt::Expr(Expr::Call(scope), _)] = &scenario.block.stmts[..] else {
        return Err(shape());
    };
    let Some((value, Expr::Call(new))) = local(init) else {
        return Err(shape());
    };
    if !scenario.sig.inputs.is_empty()
        || path(types, &new.func) != format!("{storage}::new")
        || new.args.len() != 1
        || path(types, &scope.func) != "std::thread::scope"
        || scope.args.len() != 1
    {
        return Err(shape());
    }
    let Expr::Closure(group) = &scope.args[0] else {
        return Err(shape());
    };
    let Expr::Block(block) = &*group.body else {
        return Err(shape());
    };
    if group.inputs.len() != 1 || group.asyncness.is_some() || group.capture.is_some() {
        return Err(shape());
    }
    let owner = binding(&group.inputs[0]).ok_or_else(shape)?;
    let mut handles = BTreeSet::new();
    let mut joined = false;
    let mut calls = Vec::new();
    for stmt in &block.block.stmts {
        let invalid =
            || unsupported("expected scope.spawn(|| worker(&shared, literal)) before any joins");
        let expr = match stmt {
            Stmt::Expr(expr, _) => expr,
            _ => {
                let (id, expr) = local(stmt).ok_or_else(invalid)?;
                if id == owner || id == value || !handles.insert(id.to_string()) {
                    return Err(invalid());
                }
                expr
            }
        };
        if matches!(stmt, Stmt::Expr(..)) && joins(expr, &mut handles) {
            joined = true;
            continue;
        }
        let Expr::MethodCall(m) = expr else {
            return Err(invalid());
        };
        if joined || name(&m.receiver) != Some(owner) || m.method != "spawn" || m.args.len() != 1 {
            return Err(invalid());
        }
        let Expr::Closure(c) = &m.args[0] else {
            return Err(invalid());
        };
        let body = match &*c.body {
            Expr::Block(b) => {
                let [Stmt::Expr(tail, None)] = &b.block.stmts[..] else {
                    return Err(invalid());
                };
                tail
            }
            expr => expr,
        };
        let Expr::Call(call) = body else {
            return Err(invalid());
        };
        if !c.inputs.is_empty()
            || c.capture.is_some()
            || c.asyncness.is_some()
            || name(&call.func) != Some(&worker.sig.ident)
            || call.args.len() != 2
            || !matches!(&call.args[0], Expr::Reference(r) if r.mutability.is_none() && name(&r.expr) == Some(value))
        {
            return Err(invalid());
        }
        calls.push(number(&call.args[1])?);
    }
    if !(1..=32).contains(&calls.len()) {
        return Err(unsupported("expected 1 to 32 scoped calls"));
    }
    Ok((number(&new.args[0])?, calls))
}

fn joins(expr: &Expr, handles: &mut BTreeSet<String>) -> bool {
    match expr {
        Expr::Tuple(t) => t.elems.iter().all(|e| joins(e, handles)),
        Expr::MethodCall(m) if m.method == "unwrap" && m.args.is_empty() => {
            matches!(&*m.receiver, Expr::MethodCall(j) if j.method == "join" && j.args.is_empty()
                && name(&j.receiver).is_some_and(|id| handles.remove(&id.to_string())))
        }
        _ => false,
    }
}

struct Body<'a> {
    types: &'a Types,
    shared: &'a Ident,
    mutex: bool,
    sites: Vec<Site>,
    error: Option<&'static str>,
}

impl Body<'_> {
    // A suspended store or CAS must not hide another operation in an argument.
    fn pure(&self, expr: &Expr) -> bool {
        match expr {
            Expr::Lit(e) => matches!(e.lit, Lit::Int(_) | Lit::Bool(_)),
            Expr::Path(_) => name(expr).is_some_and(|id| id != self.shared),
            Expr::Paren(e) => self.pure(&e.expr),
            Expr::Unary(e) => self.pure(&e.expr),
            Expr::Binary(e) => self.pure(&e.left) && self.pure(&e.right),
            _ => false,
        }
    }

    fn operation(&self, m: &ExprMethodCall) -> Option<Operation> {
        if name(&m.receiver) != Some(self.shared) || m.turbofish.is_some() {
            return None;
        }
        let order = |i: usize| path(self.types, &m.args[i]) == ORDER;
        match (self.mutex, m.method.to_string().as_str(), m.args.len()) {
            (true, "lock", 0) => Some(Operation::Lock),
            (false, "load", 1) if order(0) => Some(Operation::Load),
            (false, "store", 2) if self.pure(&m.args[0]) && order(1) => Some(Operation::Store),
            (false, "compare_exchange", 4)
                if self.pure(&m.args[0]) && self.pure(&m.args[1]) && order(2) && order(3) =>
            {
                Some(Operation::CompareExchange)
            }
            _ => None,
        }
    }

    // Every loop back edge must go through a choice. A strong CAS can also
    // supply the next expected value, with no separate load on a retry.
    fn retry(&self, block: &Block) -> bool {
        let Some(first) = block.stmts.first() else {
            return false;
        };
        if let Some((_, Expr::MethodCall(m))) = local(first) {
            return self.operation(m) == Some(Operation::Load);
        }
        let attempt = match &block.stmts[..] {
            [Stmt::Expr(Expr::If(guard), _), attempt, ..]
                if self.pure(&guard.cond)
                    && guard.else_branch.is_none()
                    && matches!(&guard.then_branch.stmts[..],
                        [Stmt::Expr(Expr::Return(r), _)] if r.expr.as_deref().is_some_and(|e| self.pure(e))) =>
            {
                attempt
            }
            _ => first,
        };
        matches!(attempt, Stmt::Expr(Expr::Match(m), _)
            if matches!(&*m.expr, Expr::MethodCall(c) if self.operation(c) == Some(Operation::CompareExchange)))
    }
}

impl<'a> Visit<'a> for Body<'_> {
    fn visit_item(&mut self, _: &'a Item) {
        self.error = Some("nested items are unsupported");
    }

    fn visit_pat(&mut self, pat: &'a Pat) {
        match pat {
            Pat::Wild(_) => {}
            Pat::Ident(_) if binding(pat).is_some_and(|id| id != self.shared) => {}
            Pat::TupleStruct(p) if p.path.is_ident("Ok") || p.path.is_ident("Err") => {
                visit::visit_pat(self, pat);
            }
            _ => self.error = Some("unsupported binding or shadowed shared argument"),
        }
    }

    fn visit_expr(&mut self, expr: &'a Expr) {
        if self.error.is_some() {
            return;
        }
        match expr {
            Expr::MethodCall(m) => {
                if let Some(operation) = self.operation(m) {
                    self.sites.push(Site {
                        operation,
                        range: m.span().byte_range(),
                    });
                } else if matches!(m.method.to_string().as_str(), "is_ok" | "is_err" | "unwrap")
                    && m.args.is_empty()
                    && m.turbofish.is_none()
                    && matches!(&*m.receiver, Expr::MethodCall(inner)
                        if matches!(self.operation(inner), Some(Operation::Lock | Operation::CompareExchange)))
                {
                    self.visit_expr(&m.receiver);
                } else {
                    self.error =
                        Some("expected a direct SeqCst atomic operation or a single mutex lock");
                }
            }
            Expr::Path(_) | Expr::Lit(_) if self.pure(expr) => {}
            Expr::Loop(l) if !self.retry(&l.body) => {
                self.error = Some("a retry must reach a scheduled load or a direct CAS match");
            }
            Expr::Loop(_)
            | Expr::If(_)
            | Expr::Match(_)
            | Expr::Block(_)
            | Expr::Return(_)
            | Expr::Break(_)
            | Expr::Continue(_)
            | Expr::Unary(_)
            | Expr::Binary(_)
            | Expr::Assign(_)
            | Expr::Paren(_) => visit::visit_expr(self, expr),
            _ => self.error = Some("unsupported worker expression or indirect shared access"),
        }
    }
}
