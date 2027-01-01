//! Read the unmodified syn tree again. Never translate a string produced
//! by hax, the symbolic interpreter, or the postcondition normalizer.
//! Every variable occurrence becomes a positional value in a closed term.
use crate::{Mode, input::Target};
use syn::visit::Visit;
use syn::{BinOp, Block, Expr, FnArg, ItemFn, Lit, Pat, ReturnType, Stmt, Type, UnOp};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Kind {
    Bool,
    Word,
    // Unsuffixed numerals need an unsigned anchor. In particular 2 - 3 < 1
    // is a signed comparison by default, even inside a function on bytes.
    Literal,
}

impl Kind {
    fn same(self, rhs: Self) -> Option<Self> {
        match (self, rhs) {
            (a, b) if a == b => Some(a),
            (Self::Word, Self::Literal) | (Self::Literal, Self::Word) => Some(Self::Word),
            _ => None,
        }
    }

    fn atom(self, name: &str) -> String {
        if self == Self::Bool {
            format!("(.bool {name})")
        } else {
            format!("(.uint {name})")
        }
    }
}

pub(super) struct Function {
    pub(super) width: u32,
    pub(super) arguments: Vec<Kind>,
    pub(super) result: Kind,
    pub(super) body: String,
    pub(super) pre: Option<String>,
    pub(super) post: String,
}

struct Context {
    width: Option<u32>,
    variables: Vec<(String, Kind, String)>,
}

struct Term(Kind, String);

fn ident(pat: &Pat) -> Option<String> {
    let Pat::Ident(id) = pat else { return None };
    (id.attrs.is_empty() && id.by_ref.is_none() && id.mutability.is_none() && id.subpat.is_none())
        .then(|| id.ident.to_string())
}

fn tail(block: &Block) -> Option<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(expr, None)] => Some(expr),
        _ => None,
    }
}

fn word_width(name: &str) -> Option<u32> {
    match name {
        "u8" => Some(8),
        "u16" => Some(16),
        "u32" => Some(32),
        "u64" => Some(64),
        _ => None,
    }
}

impl Visit<'_> for Context {
    fn visit_lit_int(&mut self, lit: &syn::LitInt) {
        if self.width.is_none() {
            self.width = word_width(lit.suffix());
        }
    }
}

impl Context {
    fn scalar(&mut self, ty: &Type) -> Option<Kind> {
        let Type::Path(path) = ty else { return None };
        if path.qself.is_some() {
            return None;
        }
        let bits = match path.path.get_ident()?.to_string().as_str() {
            "bool" => return Some(Kind::Bool),
            name => word_width(name)?,
        };
        (*self.width.get_or_insert(bits) == bits).then_some(Kind::Word)
    }

    fn read_root(&mut self, expr: &Expr) -> Option<Term> {
        // In (if x { 1 } else { 0 }) == 1u16 the first suffix comes last.
        // It sets the tree's width. `read` still checks every suffix and
        // requires a typed operand in each integer comparison.
        if self.width.is_none() {
            self.visit_expr(expr);
        }
        self.read(expr)
    }

    fn read(&self, expr: &Expr) -> Option<Term> {
        use Kind::{Bool, Literal, Word};
        let term = match expr {
            Expr::Path(p) if p.attrs.is_empty() && p.qself.is_none() => {
                let id = p.path.get_ident()?;
                let (_, kind, name) = self.variables.iter().rev().find(|(k, _, _)| id == k)?;
                Term(*kind, kind.atom(name))
            }
            Expr::Lit(lit) if lit.attrs.is_empty() => match &lit.lit {
                Lit::Bool(b) => Term(Bool, Bool.atom(&b.value.to_string())),
                Lit::Int(n) => {
                    let bits = self.width?;
                    let kind = if n.suffix().is_empty() {
                        Literal
                    } else if word_width(n.suffix()) == Some(bits) {
                        Word
                    } else {
                        return None;
                    };
                    let value = n.base10_parse::<u64>().ok()?;
                    if u128::from(value) >= 1u128 << bits {
                        return None;
                    }
                    Term(kind, Word.atom(&format!("(literal .U{bits} {value} rfl)")))
                }
                _ => return None,
            },
            Expr::Paren(p) if p.attrs.is_empty() => return self.read(&p.expr),
            Expr::Block(b) if b.attrs.is_empty() && b.label.is_none() => {
                return self.read(tail(&b.block)?);
            }
            Expr::Unary(u) if u.attrs.is_empty() && matches!(u.op, UnOp::Not(_)) => {
                let Term(kind, x) = self.read(&u.expr)?;
                let op = if kind == Bool { "not" } else { "complement" };
                Term(kind, format!("(.{op} {x})"))
            }
            Expr::If(i) if i.attrs.is_empty() => {
                let Term(Bool, guard) = self.read(&i.cond)? else {
                    return None;
                };
                let Term(a, yes) = self.read(tail(&i.then_branch)?)?;
                let Term(b, no) = self.read(&i.else_branch.as_ref()?.1)?;
                Term(a.same(b)?, format!("(.ite {guard} {yes} {no})"))
            }
            Expr::Binary(b) if b.attrs.is_empty() => {
                use BinOp::*;
                let Term(left, a) = self.read(&b.left)?;
                let Term(right, b_term) = self.read(&b.right)?;
                let operands = left.same(right)?;
                let (result, op) = match (&b.op, operands) {
                    (And(_), Bool) => (Bool, "and"),
                    (Or(_), Bool) => (Bool, "or"),
                    (Eq(_), Bool) => (Bool, "bin .beq"),
                    (Ne(_), Bool) => (Bool, "bin .bne"),
                    (Lt(_), Bool) => (Bool, "bin .blt"),
                    (Le(_), Bool) => (Bool, "bin .ble"),
                    (Gt(_), Bool) => (Bool, "bin .bgt"),
                    (Ge(_), Bool) => (Bool, "bin .bge"),
                    (Eq(_), Word) => (Bool, "bin .eq"),
                    (Ne(_), Word) => (Bool, "bin .ne"),
                    (Lt(_), Word) => (Bool, "bin .lt"),
                    (Le(_), Word) => (Bool, "bin .le"),
                    (Gt(_), Word) => (Bool, "bin .gt"),
                    (Ge(_), Word) => (Bool, "bin .ge"),
                    (Add(_), Word | Literal) => (operands, "bin .add"),
                    (Sub(_), Word | Literal) => (operands, "bin .sub"),
                    (Mul(_), Word | Literal) => (operands, "bin .mul"),
                    (Div(_), Word | Literal) => (operands, "bin .div"),
                    (Rem(_), Word | Literal) => (operands, "bin .rem"),
                    _ => return None,
                };
                Term(result, format!("(.{op} {a} {b_term})"))
            }
            _ => return None,
        };
        Some(term)
    }

    fn predicate(&mut self, expr: &Expr) -> Option<String> {
        match self.read_root(expr)? {
            Term(Kind::Bool, term) => Some(term),
            _ => None,
        }
    }
}

impl Function {
    pub(super) fn read(f: &ItemFn, target: &Target, mode: Mode) -> Option<Self> {
        let mut ctx = Context {
            width: None,
            variables: Vec::new(),
        };
        if f.sig.ident != target.name || f.sig.inputs.len() != target.arity || target.arity == 0 {
            return None;
        }
        let mut arguments = Vec::new();
        for (i, arg) in f.sig.inputs.iter().enumerate() {
            let FnArg::Typed(arg) = arg else { return None };
            let name = ident(&arg.pat)?;
            if !arg.attrs.is_empty() || ctx.variables.iter().any(|(k, _, _)| *k == name) {
                return None;
            }
            let kind = ctx.scalar(&arg.ty)?;
            arguments.push(kind);
            ctx.variables.push((name, kind, format!("v{i}")));
        }
        let ReturnType::Type(_, ty) = &f.sig.output else {
            return None;
        };
        let result = ctx.scalar(ty)?;
        let Term(actual, body) = ctx.read_root(tail(&f.block)?)?;
        actual.same(result)?;
        let mut pre = None;
        let mut post = None;
        for attr in &f.attrs {
            let path = attr.path();
            if path.is_ident("doc") {
                continue;
            }
            if path.segments.len() != 2 || path.segments[0].ident != "hax_lib" {
                return None;
            }
            match path.segments[1].ident.to_string().as_str() {
                "requires" if pre.is_none() => {
                    pre = Some(ctx.predicate(&attr.parse_args().ok()?)?);
                }
                "ensures" if post.is_none() => {
                    let closure = attr.parse_args::<syn::ExprClosure>().ok()?;
                    if closure.inputs.len() != 1 {
                        return None;
                    }
                    let name = ident(&closure.inputs[0])?;
                    ctx.variables.push((name, result, "ret".to_owned()));
                    post = Some(ctx.predicate(&closure.body)?);
                    ctx.variables.pop();
                }
                _ => return None,
            }
        }
        if pre.is_some() != target.requires || post.is_some() != (mode == Mode::Contracts) {
            return None;
        }
        Some(Self {
            // A Boolean-only term contains no word to evaluate.
            width: ctx.width.unwrap_or(8),
            arguments,
            result,
            body,
            pre,
            post: post.unwrap_or_else(|| "(.bool true)".into()),
        })
    }
}
