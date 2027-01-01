//! A bounded non-vacuity check on an already selected function or wrapper.
//! This never edits a contract, runs user code, or proves a Lean theorem.
pub(crate) mod diagnostics;

use proc_macro2::{TokenStream, TokenTree};
use std::collections::HashMap;
use syn::{BinOp, Block, Expr, FnArg, ItemFn, Lit, Meta, Pat, Stmt, Type, UnOp};

/// Bounded Rust-side check of the stated input assumptions. This does not
/// establish an existence theorem in Lean or a property of the function body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// No explicit requires clause.
    Absent,
    /// No possible input in the completely checked domain.
    Impossible(String),
    /// One checked scalar assignment in declaration order, with precondition
    /// arithmetic checked for all inputs. Whole-receiver getters list the
    /// scalar fields, leaving independent enum fields free.
    Witness(Vec<(String, String)>),
    /// Evaluating the precondition overflows or divides by zero on `inputs`.
    /// Blocks verification even if another input satisfies it.
    Panics {
        /// One such assignment, in the same form as a witness.
        inputs: Vec<(String, String)>,
        /// Whether some input makes the precondition true. None if the
        /// bounded search could not tell.
        satisfiable: Option<bool>,
    },
    /// The bounded analysis reached no verdict. Blocks verification without
    /// asserting impossibility.
    Unknown(String),
}

impl Status {
    pub(crate) fn json(&self) -> serde_json::Value {
        use serde_json::json;
        let list = |inputs: &[(String, String)]| -> serde_json::Value {
            let input = |(name, value): &(String, String)| json!({"name": name, "value": value});
            inputs.iter().map(input).collect()
        };
        match self {
            Self::Absent => json!({"status": "absent"}),
            Self::Impossible(reason) => json!({"status": "impossible", "reason": reason}),
            Self::Witness(inputs) => json!({"status": "witness", "inputs": list(inputs)}),
            Self::Panics {
                inputs,
                satisfiable,
            } => json!({
                "status": "panics", "panics_on": list(inputs),
                "satisfiable": satisfiable, "reason": FAULT,
            }),
            Self::Unknown(reason) => json!({"status": "unknown", "reason": reason}),
        }
    }
}

impl std::fmt::Display for Status {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Absent => f.write_str("precondition=absent"),
            Self::Impossible(reason) => write!(f, "precondition=impossible ({reason})"),
            Self::Unknown(reason) => write!(
                f,
                "precondition=unknown (satisfiability not established, {reason})"
            ),
            Self::Panics {
                inputs,
                satisfiable,
            } => {
                write!(f, "precondition=panics ({FAULT} at")?;
                assignments(f, inputs)?;
                f.write_str(match satisfiable {
                    Some(true) => ", another input satisfies it)",
                    Some(false) => ", no input satisfies it)",
                    None => ", satisfiability not established)",
                })
            }
            Self::Witness(inputs) => {
                f.write_str("precondition=witness")?;
                assignments(f, inputs)
            }
        }
    }
}

fn assignments(f: &mut std::fmt::Formatter<'_>, inputs: &[(String, String)]) -> std::fmt::Result {
    inputs
        .iter()
        .try_for_each(|(name, value)| write!(f, " {name}={value}"))
}

const MAX_PARAMS: usize = 32;
const MAX_TOKENS: usize = 256;
const MAX_DEPTH: usize = 32;
const MAX_STEPS: usize = 65_536;
const CONSTANT_FALSE: &str = "requires contains a constant false condition";
const LIMIT: &str = "precondition analysis limit reached";
const TYPES: &str = "unsupported or inconsistent precondition types";
const SYNTAX: &str = "unsupported precondition syntax";
const ARITHMETIC: &str = "no witness found for arithmetic outside the complete comparison check";
const FAULT: &str = "evaluating it overflows or divides by zero";
const DOMAIN_LIMIT: &str =
    "could not rule out overflow or division by zero within the precondition analysis limit";
type Check<T> = Result<T, &'static str>;

/// The caller still validates the input language, including its policy on
/// duplicate attributes. Analyze all requires together, without dropping any.
pub(crate) fn analyze(function: &ItemFn) -> Status {
    inspect(function, function.sig.inputs.len(), || parameters(function))
        .unwrap_or_else(|reason| Status::Unknown(reason.into()))
}

// A whole-receiver getter can only mention scalar fields. The method checker
// has validated every field and the nonempty acyclic enum definitions. Keep
// the actual receiver in the proof and use only those scalars for this search.
pub(crate) fn analyze_getter<'a>(
    function: &ItemFn,
    fields: impl ExactSizeIterator<Item = (&'a str, &'a str)>,
) -> Status {
    inspect(function, fields.len(), || {
        let mut args = function.sig.inputs.iter();
        let (Some(FnArg::Typed(receiver)), None) = (args.next(), args.next()) else {
            return Err(TYPES);
        };
        let Pat::Ident(receiver) = &*receiver.pat else {
            return Err(TYPES);
        };
        let mut params = Vec::new();
        for (field, ty) in fields {
            params.push(Param {
                name: format!("{}.{field}", receiver.ident),
                ty: if ty == "bool" {
                    Ty::Bool
                } else {
                    Ty::unsigned(ty)?
                },
            });
        }
        Ok(params)
    })
    .unwrap_or_else(|reason| Status::Unknown(reason.into()))
}

fn clauses(attrs: &[syn::Attribute], mut tokens: usize) -> Check<Vec<Expr>> {
    let mut clauses = Vec::new();
    for attr in attrs {
        let path = attr.path();
        if path.is_ident("doc") {
            continue;
        }
        if !matches!(attr.style, syn::AttrStyle::Outer)
            || path.leading_colon.is_some()
            || path.segments.len() != 2
            || path.segments[0].ident != "hax_lib"
            || path.segments.iter().any(|s| !s.arguments.is_none())
        {
            return Err("unrecognized attribute may affect the precondition");
        }
        if path.segments[1].ident == "ensures" {
            continue;
        }
        let Meta::List(list) = &attr.meta else {
            return Err(SYNTAX);
        };
        if path.segments[1].ident != "requires" {
            return Err(SYNTAX);
        }
        count_tokens(list.tokens.clone(), &mut tokens, 0)?;
        clauses.push(attr.parse_args::<Expr>().map_err(|_| SYNTAX)?);
    }
    Ok(clauses)
}

fn inspect(
    f: &ItemFn,
    parameter_count: usize,
    parameters: impl FnOnce() -> Check<Vec<Param>>,
) -> Check<Status> {
    let clauses = clauses(&f.attrs, MAX_TOKENS)?;
    if clauses.is_empty() {
        return Ok(Status::Absent);
    }
    if parameter_count > MAX_PARAMS {
        // A literal false (including parentheses) needs no input assignments.
        // Parse only within the existing token/depth budget. Do not fold
        // expressions or attempt any search once the input bound is exceeded.
        if let [clause] = clauses.as_slice()
            && let Ok(Term {
                ty: Ty::Bool,
                node: Node::Literal(0),
            }) = Term::parse(clause, &[], 0)
        {
            return Ok(Status::Impossible(CONSTANT_FALSE.into()));
        }
        return Err(LIMIT);
    }
    let params = parameters()?;
    let mut cuts = Vec::new();
    let mut predicates = Vec::new();
    for clause in &clauses {
        let mut term = Term::parse(clause, &params, 0)?;
        term.resolve(Ty::Bool, &mut cuts)?;
        predicates.push(term);
    }
    let mut trial = Trial::new(Vec::new());
    // A satisfying assignment alone cannot justify a partial predicate.
    // For example, x + 1 > 0 holds at 0u8 but overflows at 255u8.
    let fault = check_defined(&predicates, &params, &mut trial)?;
    let solution = solve(&predicates, &params, &cuts, &mut trial);
    if let Some(inputs) = fault {
        // Without a verdict on the other inputs, the fault is still certain.
        return Ok(Status::Panics {
            inputs,
            satisfiable: solution.ok().map(|found| found.is_some()),
        });
    }
    if let Some(inputs) = solution? {
        return Ok(Status::Witness(inputs));
    }
    let reason = if predicates
        .iter()
        .any(|p| matches!(p.node, Node::Literal(0)))
    {
        CONSTANT_FALSE
    } else if trial.arithmetic {
        "no input satisfies all requires after exhaustive Boolean and u8 evaluation"
    } else {
        "no input satisfies all requires under the declared scalar bounds and comparisons"
    };
    Ok(Status::Impossible(reason.into()))
}

// Find an input that makes every predicate true. None is a verdict on the
// whole domain. An unfinished search is an error.
fn solve(
    predicates: &[Term],
    params: &[Param],
    cuts: &[(Ty, i128)],
    trial: &mut Trial,
) -> Check<Option<Vec<(String, String)>>> {
    let mut domains = representatives(params, cuts);
    let mut found = search(predicates, params, &domains, trial)?;
    if !found && trial.arithmetic {
        // Order representatives can miss arithmetic solutions. For byte and
        // Boolean inputs, try the entire domain under the same step limit.
        // Nothing can be inferred from an unfinished enumeration.
        if domains
            .keys()
            .any(|ty| !matches!(ty, Ty::Bool | Ty::Unsigned(8)))
        {
            return Err(ARITHMETIC);
        }
        if let Some(bytes) = domains.get_mut(&Ty::Unsigned(8)) {
            *bytes = (0..=i128::from(u8::MAX)).collect();
            found = search(predicates, params, &domains, trial)?;
        }
    }
    if !found {
        return Ok(None);
    }
    if trial.values.iter().flatten().any(|v| v.0 != v.1) {
        return Err("precondition search did not resolve a concrete input");
    }
    Ok(Some(concrete(params, &trial.values)))
}

// The evaluation never read an argument without a single value, for example
// after a short circuit. Any value gives the same result there.
fn concrete(params: &[Param], values: &[Option<Interval>]) -> Vec<(String, String)> {
    let text = |(p, value): (&Param, &Option<Interval>)| {
        let n = value.map_or(0, |v| v.0);
        let value = if p.ty == Ty::Bool {
            (n != 0).to_string()
        } else {
            n.to_string()
        };
        (p.name.clone(), value)
    };
    params.iter().zip(values).map(text).collect()
}

// Bound the attribute before asking syn to recursively parse its expression.
fn count_tokens(stream: TokenStream, left: &mut usize, depth: usize) -> Check<()> {
    if depth > MAX_DEPTH {
        return Err(LIMIT);
    }
    for token in stream {
        *left = left.checked_sub(1).ok_or(LIMIT)?;
        match token {
            TokenTree::Group(g) => count_tokens(g.stream(), left, depth + 1)?,
            TokenTree::Literal(l) if l.to_string().len() > 128 => return Err(LIMIT),
            _ => {}
        }
    }
    Ok(())
}

#[derive(Debug, Copy, Clone, Eq, PartialEq, Hash)]
enum Ty {
    Bool,
    Unsigned(u32),
    // Unsuffixed integer literals use their expression's context, falling
    // back to Rust's i32 only when no context constrains the expression.
    Inferred,
}

impl Ty {
    fn unsigned(name: &str) -> Check<Self> {
        match name {
            "u8" => Ok(Self::Unsigned(8)),
            "u16" => Ok(Self::Unsigned(16)),
            "u32" => Ok(Self::Unsigned(32)),
            "u64" => Ok(Self::Unsigned(64)),
            _ => Err(TYPES),
        }
    }

    fn common(self, other: Self) -> Check<Self> {
        match (self, other) {
            (Self::Inferred, Self::Unsigned(_)) => Ok(other),
            (Self::Unsigned(_), Self::Inferred) => Ok(self),
            _ if self == other => Ok(self),
            _ => Err(TYPES),
        }
    }

    fn bounds(self) -> (i128, i128) {
        match self {
            Self::Bool => (0, 1),
            Self::Unsigned(bits) => (0, (1i128 << bits) - 1),
            Self::Inferred => (i32::MIN.into(), i32::MAX.into()),
        }
    }
}

struct Param {
    name: String,
    ty: Ty,
}

fn parameters(f: &ItemFn) -> Check<Vec<Param>> {
    if f.sig.generics.lt_token.is_some()
        || f.sig.generics.where_clause.is_some()
        || f.sig.variadic.is_some()
    {
        return Err(TYPES);
    }
    arguments(f.sig.inputs.iter())
}

fn arguments<'a>(inputs: impl Iterator<Item = &'a FnArg>) -> Check<Vec<Param>> {
    let mut params = Vec::new();
    for input in inputs {
        let FnArg::Typed(p) = input else {
            return Err(TYPES);
        };
        let (Pat::Ident(id), Type::Path(t)) = (&*p.pat, &*p.ty) else {
            return Err(TYPES);
        };
        let name = id.ident.to_string();
        if !p.attrs.is_empty()
            || !id.attrs.is_empty()
            || id.by_ref.is_some()
            || id.subpat.is_some()
            || id.mutability.is_some()
            || t.qself.is_some()
            || name.starts_with("r#")
            || params.iter().any(|p: &Param| p.name == name)
        {
            return Err("unsupported or ambiguous parameter binding");
        }
        let ty = if t.path.is_ident("bool") {
            Ty::Bool
        } else {
            Ty::unsigned(&t.path.get_ident().ok_or(TYPES)?.to_string())?
        };
        params.push(Param { name, ty });
    }
    Ok(params)
}

// All values, including the endpoints of u64, fit in i128. Boolean values are
// ordered as in Rust (false < true). A checked operation may still overflow.
struct Term<'a> {
    ty: Ty,
    node: Node<'a>,
}

enum Node<'a> {
    Literal(i128),
    Parameter(usize),
    Not(Box<Term<'a>>),
    Binary(&'a syn::ExprBinary, Box<Term<'a>>, Box<Term<'a>>),
    If(Box<Term<'a>>, Box<Term<'a>>, Box<Term<'a>>),
}

fn tail(block: &Block) -> Check<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(e, None)] => Ok(e),
        _ => Err("precondition block may introduce local bindings or effects"),
    }
}

impl<'a> Term<'a> {
    fn parse(expr: &'a Expr, params: &[Param], depth: usize) -> Check<Self> {
        if depth > MAX_DEPTH {
            return Err(LIMIT);
        }
        let child = |e| Self::parse(e, params, depth + 1).map(Box::new);
        let (ty, node) = match expr {
            Expr::Paren(e) if e.attrs.is_empty() => return Self::parse(&e.expr, params, depth + 1),
            Expr::Block(e) if e.attrs.is_empty() && e.label.is_none() => {
                return Self::parse(tail(&e.block)?, params, depth + 1);
            }
            Expr::Path(e) if e.attrs.is_empty() && e.qself.is_none() => {
                if let Some(id) = e.path.get_ident() {
                    let i = params
                        .iter()
                        .position(|p| id == &p.name)
                        .ok_or("unbound precondition name")?;
                    (params[i].ty, Node::Parameter(i))
                } else if e.path.leading_colon.is_none()
                    && e.path.segments.len() == 2
                    && e.path.segments.iter().all(|s| s.arguments.is_none())
                {
                    // Only primitive MIN/MAX paths in a scope already checked
                    // by the caller for shadowed primitive names.
                    let ty = Ty::unsigned(&e.path.segments[0].ident.to_string())?;
                    let value = match e.path.segments[1].ident.to_string().as_str() {
                        "MIN" => ty.bounds().0,
                        "MAX" => ty.bounds().1,
                        _ => return Err(SYNTAX),
                    };
                    (ty, Node::Literal(value))
                } else {
                    return Err(SYNTAX);
                }
            }
            Expr::Field(e) if e.attrs.is_empty() => {
                let (Expr::Path(base), syn::Member::Named(field)) = (&*e.base, &e.member) else {
                    return Err(SYNTAX);
                };
                if !base.attrs.is_empty() || base.qself.is_some() {
                    return Err(SYNTAX);
                }
                let name = format!("{}.{field}", base.path.get_ident().ok_or(SYNTAX)?);
                let i = params.iter().position(|p| p.name == name).ok_or(TYPES)?;
                (params[i].ty, Node::Parameter(i))
            }
            Expr::Lit(e) if e.attrs.is_empty() => match &e.lit {
                Lit::Bool(b) => (Ty::Bool, Node::Literal(b.value.into())),
                Lit::Int(n) => {
                    let ty = if n.suffix().is_empty() {
                        Ty::Inferred
                    } else {
                        Ty::unsigned(n.suffix())?
                    };
                    (ty, Node::Literal(n.base10_parse().map_err(|_| TYPES)?))
                }
                _ => return Err(TYPES),
            },
            Expr::Unary(e) if e.attrs.is_empty() && matches!(e.op, UnOp::Not(_)) => {
                let inner = child(&e.expr)?;
                (inner.ty, Node::Not(inner))
            }
            Expr::Binary(e) if e.attrs.is_empty() => {
                use BinOp::*;
                let (left, right) = (child(&e.left)?, child(&e.right)?);
                let operands = left.ty.common(right.ty)?;
                let ty = match e.op {
                    And(_) | Or(_) if operands == Ty::Bool => Ty::Bool,
                    Lt(_) | Gt(_) | Le(_) | Ge(_) | Eq(_) | Ne(_) => Ty::Bool,
                    Add(_) | Sub(_) | Mul(_) | Div(_) | Rem(_) if operands != Ty::Bool => operands,
                    _ => return Err(SYNTAX),
                };
                (ty, Node::Binary(e, left, right))
            }
            Expr::If(e) if e.attrs.is_empty() => {
                let cond = child(&e.cond)?;
                cond.ty.common(Ty::Bool)?;
                let yes = child(tail(&e.then_branch)?)?;
                let no = child(&e.else_branch.as_ref().ok_or(SYNTAX)?.1)?;
                (yes.ty.common(no.ty)?, Node::If(cond, yes, no))
            }
            _ => return Err(SYNTAX),
        };
        Ok(Self { ty, node })
    }

    // Propagate the integer width before folding. In x < 250 + 5 both
    // literals have x's type. Keep an undefined operation for evaluation,
    // since a short-circuiting branch may never execute it.
    fn resolve(&mut self, expected: Ty, cuts: &mut Vec<(Ty, i128)>) -> Check<()> {
        self.ty = self.ty.common(expected)?;
        let folded = match &mut self.node {
            Node::Literal(n) => {
                let (min, max) = self.ty.bounds();
                if !(min..=max).contains(n) {
                    return Err("integer literal outside its resolved type");
                }
                Some(*n)
            }
            Node::Parameter(_) => None,
            Node::Not(inner) => {
                inner.resolve(self.ty, cuts)?;
                inner.literal().map(|x| invert(self.ty, x))
            }
            Node::Binary(expr, a, b) => {
                use BinOp::*;
                let op = expr.op;
                let inputs = if self.ty == Ty::Bool {
                    a.ty.common(b.ty)?
                } else {
                    self.ty
                };
                a.resolve(inputs, cuts)?;
                b.resolve(inputs, cuts)?;
                if let (Node::Parameter(i), Node::Parameter(j)) = (&a.node, &b.node)
                    && i == j
                    && matches!(op, Sub(_) | Eq(_) | Ne(_) | Lt(_) | Le(_) | Gt(_) | Ge(_))
                {
                    // Keep the correlation of two reads of the same scalar.
                    // These operations have the same result for every x op x.
                    binary(op, 0, 0, self.ty)
                } else {
                    a.literal()
                        .zip(b.literal())
                        .and_then(|(x, y)| binary(op, x, y, self.ty))
                }
            }
            Node::If(cond, yes, no) => {
                cond.resolve(Ty::Bool, cuts)?;
                yes.resolve(self.ty, cuts)?;
                no.resolve(self.ty, cuts)?;
                cond.literal()
                    .and_then(|c| if c == 1 { yes.literal() } else { no.literal() })
            }
        };
        if let Some(n) = folded {
            self.node = Node::Literal(n);
            cuts.push((self.ty, n));
        }
        Ok(())
    }

    fn literal(&self) -> Option<i128> {
        match self.node {
            Node::Literal(n) => Some(n),
            _ => None,
        }
    }

    fn eval(&self, trial: &mut Trial) -> Result<Interval, Stop<'a>> {
        trial.remaining = trial.remaining.checked_sub(1).ok_or(Stop::Limit)?;
        match &self.node {
            Node::Literal(n) => Ok(Interval::point(*n)),
            Node::Parameter(i) => {
                let value = trial.values[*i].ok_or(Stop::Need(*i))?;
                if value.0 != value.1 {
                    trial.split = Some(*i);
                }
                Ok(value)
            }
            Node::If(cond, yes, no) => match cond.eval(trial)? {
                Interval(1, 1) => yes.eval(trial),
                Interval(0, 0) => no.eval(trial),
                _ => trial.guarded(|t| Ok(yes.eval(t)?.join(no.eval(t)?))),
            },
            Node::Not(inner) => {
                let Interval(lo, hi) = inner.eval(trial)?;
                if self.ty != Ty::Bool {
                    trial.arithmetic = true;
                }
                Ok(Interval(invert(self.ty, hi), invert(self.ty, lo)))
            }
            Node::Binary(expr, a, b) => {
                let op = expr.op;
                let x = a.eval(trial)?;
                if (matches!(op, BinOp::And(_)) && x == Interval(0, 0))
                    || (matches!(op, BinOp::Or(_)) && x == Interval(1, 1))
                {
                    return Ok(x);
                }
                let y = if x == Interval(0, 1) && matches!(op, BinOp::And(_) | BinOp::Or(_)) {
                    trial.guarded(|t| b.eval(t))?
                } else {
                    b.eval(trial)?
                };
                if self.ty != Ty::Bool {
                    trial.arithmetic = true;
                }
                x.apply(op, y, self.ty).ok_or(Stop::Undefined(expr, y))
            }
        }
    }
}

fn invert(ty: Ty, n: i128) -> i128 {
    match ty {
        Ty::Bool => 1 - n,
        Ty::Unsigned(_) => ty.bounds().1 - n,
        Ty::Inferred => !n,
    }
}

fn binary(op: BinOp, x: i128, y: i128, ty: Ty) -> Option<i128> {
    use BinOp::*;
    let result = match op {
        Eq(_) => (x == y).into(),
        Ne(_) => (x != y).into(),
        Lt(_) => (x < y).into(),
        Le(_) => (x <= y).into(),
        Gt(_) => (x > y).into(),
        Ge(_) => (x >= y).into(),
        And(_) => x & y,
        Or(_) => x | y,
        Add(_) => x.checked_add(y)?,
        Sub(_) => x.checked_sub(y)?,
        Mul(_) => x.checked_mul(y)?,
        // i128's remainder would miss the i32::MIN % -1 overflow.
        Div(_) | Rem(_) if ty == Ty::Inferred && x == i128::from(i32::MIN) && y == -1 => {
            return None;
        }
        Div(_) => x.checked_div(y)?,
        Rem(_) => x.checked_rem(y)?,
        _ => return None,
    };
    let (min, max) = ty.bounds();
    (min..=max).contains(&result).then_some(result)
}

// Closed bounds. Singleton inputs use the same checked interpreter for the
// concrete witness search. Only the definedness check uses wider intervals.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Interval(i128, i128);

impl Interval {
    fn point(n: i128) -> Self {
        Self(n, n)
    }

    fn join(self, other: Self) -> Self {
        Self(self.0.min(other.0), self.1.max(other.1))
    }

    fn apply(self, op: BinOp, rhs: Self, ty: Ty) -> Option<Self> {
        let (Self(a, b), Self(c, d)) = (self, rhs);
        let at = |x, y| binary(op, x, y, ty).map(Self::point);
        if a == b && c == d {
            return at(a, c);
        }
        // An intersection may contain equal values even when no endpoints
        // match. Division must also account for an interior zero.
        if matches!(op, BinOp::Eq(_) | BinOp::Ne(_)) && a <= d && c <= b {
            return Some(Self(0, 1));
        }
        if matches!(op, BinOp::Div(_) | BinOp::Rem(_)) && c <= 0 && d >= 0 {
            return None;
        }
        // With a fixed divisor sign, extrema occur at corners except for
        // remainder. Checking the corners also catches MIN % -1.
        let corners = at(a, c)?.join(at(a, d)?).join(at(b, c)?).join(at(b, d)?);
        if matches!(op, BinOp::Rem(_)) {
            // Rust gives the remainder the sign of the dividend. Its
            // magnitude is below the divisor's and at most the dividend's.
            let limit = c.abs().max(d.abs()) - 1;
            return Some(Self(a.min(0).max(-limit), b.max(0).min(limit)));
        }
        Some(corners)
    }
}

// Completeness for order comparisons: in each open gap between consecutive
// constants, an assignment to k variables can use at most k distinct values.
// Replace them in order by the first k values of the gap. Every comparison,
// including comparisons between variables, and therefore control flow, is
// unchanged. Arithmetic on a variable invalidates that argument. It requires
// a concrete witness or an exhaustive search.
fn representatives(params: &[Param], cuts: &[(Ty, i128)]) -> HashMap<Ty, Vec<i128>> {
    let mut domains = HashMap::new();
    for p in params {
        domains.entry(p.ty).or_insert_with(|| {
            if p.ty == Ty::Bool {
                return vec![0, 1];
            }
            let k = params.iter().filter(|other| other.ty == p.ty).count() as i128;
            let max = p.ty.bounds().1;
            let mut values = Vec::new();
            let constants = cuts.iter().filter_map(|&(ty, n)| (ty == p.ty).then_some(n));
            for n in [0, max].into_iter().chain(constants) {
                // Include a predecessor too, for witnesses near upper bounds.
                values.extend((n - 1).max(0)..=(n + k).min(max));
            }
            values.sort_unstable();
            values.dedup();
            values
        });
    }
    domains
}

struct Trial {
    values: Vec<Option<Interval>>,
    remaining: usize,
    arithmetic: bool,
    split: Option<usize>,
}

impl Trial {
    fn new(values: Vec<Option<Interval>>) -> Self {
        Self {
            values,
            remaining: MAX_STEPS,
            arithmetic: false,
            split: None,
        }
    }

    // If a branch might fault, first separate the inputs that take it.
    // In x == 0 && x + y > 0, splitting y cannot recover the guard on x.
    fn guarded<'a>(
        &mut self,
        branch: impl FnOnce(&mut Self) -> Result<Interval, Stop<'a>>,
    ) -> Result<Interval, Stop<'a>> {
        let guard = self.split;
        branch(self).inspect_err(|_| self.split = guard)
    }
}

enum Stop<'a> {
    Need(usize),
    Undefined(&'a syn::ExprBinary, Interval),
    Limit,
}

// Every box covers all combinations of its argument intervals. A possible
// fault can be an artifact of losing a guard such as x < 255 before x + 1.
// Bisect a non-singleton input read on that path and check *both* halves.
// With only singleton reads the fault is real, so return that input. Use an
// explicit worklist and share the evaluation budget with the concrete search.
fn check_defined(
    predicates: &[Term],
    params: &[Param],
    trial: &mut Trial,
) -> Check<Option<Vec<(String, String)>>> {
    let full = params
        .iter()
        .map(|p| {
            let (lo, hi) = p.ty.bounds();
            Some(Interval(lo, hi))
        })
        .collect();
    let mut pending = vec![full];
    let mut fault = None;
    'boxes: while let Some(inputs) = pending.pop() {
        trial.values = inputs;
        for predicate in predicates {
            trial.split = None;
            match predicate.eval(trial) {
                Ok(_) => {}
                Err(Stop::Limit) => return Err(DOMAIN_LIMIT),
                Err(Stop::Need(_)) => return Err(TYPES),
                Err(Stop::Undefined(..)) => {
                    let Some(i) = trial.split else {
                        fault = Some(concrete(params, &trial.values));
                        break 'boxes;
                    };
                    // Report a small input by looking at the lower half first.
                    let Interval(lo, hi) = trial.values[i].ok_or(TYPES)?;
                    let mid = (lo + hi) / 2;
                    trial.values[i] = Some(Interval(mid + 1, hi));
                    pending.push(trial.values.clone());
                    trial.values[i] = Some(Interval(lo, mid));
                    pending.push(std::mem::take(&mut trial.values));
                    break;
                }
            }
        }
    }
    trial.values = vec![None; params.len()];
    trial.arithmetic = false;
    trial.split = None;
    Ok(fault)
}

// Assign only a parameter actually read on this path. A failed comparison
// before the next read rules out every completion of this partial input.
fn search(
    predicates: &[Term],
    params: &[Param],
    domains: &HashMap<Ty, Vec<i128>>,
    trial: &mut Trial,
) -> Check<bool> {
    for p in predicates {
        match p.eval(trial) {
            Ok(Interval(1, 1)) => {}
            Ok(Interval(0, 0)) => return Ok(false),
            Ok(_) => return Err(TYPES),
            Err(Stop::Limit) => return Err(LIMIT),
            // No completion of this input gives the predicate a value.
            Err(Stop::Undefined(..)) => return Ok(false),
            Err(Stop::Need(i)) => {
                for &value in &domains[&params[i].ty] {
                    trial.values[i] = Some(Interval::point(value));
                    if search(predicates, params, domains, trial)? {
                        return Ok(true);
                    }
                }
                trial.values[i] = None;
                return Ok(false);
            }
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::{prelude::*, test_runner::RngSeed};

    fn check(parameters: &str, requires: &[&str]) -> Status {
        let attrs: String = requires
            .iter()
            .map(|expr| format!("#[hax_lib::requires({expr})]\n"))
            .collect();
        let source =
            format!("{attrs}#[hax_lib::ensures(|r| r)] fn f({parameters}) -> bool {{ false }}");
        analyze(&syn::parse_str(&source).unwrap())
    }

    fn witness(status: Status) -> Vec<(String, String)> {
        let Status::Witness(inputs) = status else {
            panic!("expected a witness, got {status:?}")
        };
        inputs
    }

    // The reported input and whether any input satisfies the condition.
    fn panics(status: Status) -> (Vec<(String, String)>, Option<bool>) {
        let Status::Panics {
            inputs,
            satisfiable,
        } = status
        else {
            panic!("expected a panicking input, got {status:?}")
        };
        (inputs, satisfiable)
    }

    #[test]
    fn absent_false_true_and_unknown_are_distinct() {
        assert_eq!(check("x: u8", &[]), Status::Absent);
        for expr in [
            "false",
            "!true",
            "(1 + 2) == 4",
            "false || 4 < 3",
            "true != true",
        ] {
            assert!(
                matches!(check("x: u8", &[expr]), Status::Impossible(_)),
                "{expr}"
            );
        }
        // A precondition witness says nothing about this function's false body.
        assert_eq!(
            witness(check("x: u32, flag: bool", &["true"])),
            [("x".into(), "0".into()), ("flag".into(), "false".into())]
        );
        assert!(matches!(
            check("x: u8", &["external(x)"]),
            Status::Unknown(_)
        ));
    }

    #[test]
    fn unsigned_limits_include_both_endpoints_without_wrapping() {
        for ty in ["u8", "u16", "u32", "u64"] {
            let sig = format!("x: {ty}");
            let max = match ty {
                "u8" => u64::from(u8::MAX),
                "u16" => u64::from(u16::MAX),
                "u32" => u64::from(u32::MAX),
                _ => u64::MAX,
            };
            for expr in [
                "x < 0".into(),
                "!(0 <= x)".into(),
                "x != x".into(),
                format!("x < {ty}::MIN"),
                format!("x > {ty}::MAX"),
                format!("{max}{ty} < x"),
                format!("x > {max}"),
                format!("x != {max} && x >= {max}"),
            ] {
                assert!(
                    matches!(check(&sig, &[&expr]), Status::Impossible(_)),
                    "{ty}: {expr}"
                );
            }
            let expr = format!("{max} - 1 < x && x <= {ty}::MAX");
            assert_eq!(witness(check(&sig, &[&expr]))[0].1, max.to_string());
            assert_eq!(witness(check(&sig, &["x == 0"]))[0].1, "0");
        }
        assert_eq!(
            witness(check("x: u64", &["x == 0xffff_ffff_ffff_ffffu64"]))[0].1,
            u64::MAX.to_string()
        );
        assert_eq!(
            witness(check("x: u8", &["x == 0b1010 && x == 0o12u8"]))[0].1,
            "10"
        );
    }

    #[test]
    fn conjunctions_disjunctions_and_order_between_variables() {
        let sig = "x: u64, y: u64, z: u64, flag: bool";
        for expr in [
            "x >= 5 && x < 5",
            "3 < x && x < 4",
            "x >= 2 && x <= 3 && x != 2 && x != 3",
            "(x <= 4 || x > 7) && x > 4 && 7 >= x",
            "!(x < y || y <= x)",
            "x < y && y <= z && z <= x",
            "x == y && y == z && x != z",
            "flag && !flag",
            "flag == !flag",
            "flag < false || flag > true",
            "(flag || x == y) && !flag && x != y",
            "if flag { !flag } else { flag }",
            "(if flag { x } else { y }) > z && x <= z && y <= z",
        ] {
            let result = check(sig, &[expr]);
            assert!(
                matches!(result, Status::Impossible(_)),
                "{expr}: {result:?}"
            );
        }
        let model = witness(check(sig, &["x > 40 && x < y && y < z && z < 44 && flag"]));
        assert_eq!(
            model,
            [
                ("x".into(), "41".into()),
                ("y".into(), "42".into()),
                ("z".into(), "43".into()),
                ("flag".into(), "true".into())
            ]
        );
    }

    #[test]
    fn every_clause_must_hold_on_the_same_input() {
        assert!(matches!(
            check("x: u8", &["x < 10", "x >= 10"]),
            Status::Impossible(_)
        ));
        assert!(matches!(
            check("x: u8", &["true", "false"]),
            Status::Impossible(_)
        ));
        let inputs = witness(check("x: u8, b: bool", &["x == 5 || b", "!b", "x >= 3"]));
        assert_eq!(
            inputs,
            [("x".into(), "5".into()), ("b".into(), "false".into())]
        );
        assert!(matches!(
            check("x: u8", &["x == 1", "opaque(x)"]),
            Status::Unknown(_)
        ));
    }

    #[test]
    fn analyzes_the_extracted_inputs_even_for_a_post_borrow_tuple() {
        let source = "#[hax_lib::requires(verificable_field0 > x && x >= 255)]
            #[hax_lib::ensures(|r| r.0 == r.1)]
            pub fn verificable_method_41_set(verificable_field0: u8, x: u8) -> (u8, u8) {
                let mut s = A { n: verificable_field0 };
                let result = s.set(x);
                (result, s.n)
            }";
        assert!(matches!(
            analyze(&syn::parse_str(source).unwrap()),
            Status::Impossible(_)
        ));
        let model = witness(analyze(
            &syn::parse_str(&source.replace(">= 255", ">= 254")).unwrap(),
        ));
        assert_eq!(
            model,
            [
                ("verificable_field0".into(), "255".into()),
                ("x".into(), "254".into())
            ]
        );
    }

    #[test]
    fn never_guesses_types_bindings_or_arithmetic() {
        for expr in [
            "x < 256",
            "x >= 0u32",
            "x > 255i8",
            "x > 1usize",
            "x < 0u8 || x == true",
            "x > MAX",
            "x > Alias::MAX",
            "{ let x = 9; x == 1 }",
            "if x == 1 { let x = false; x } else { false }",
            "unknown == x",
            "x >",
        ] {
            let result = check("x: u8", &[expr]);
            assert!(matches!(result, Status::Unknown(_)), "{expr}: {result:?}");
        }
        // Wrapped results would satisfy most of these.
        for (expr, x) in [
            ("x == 0 && (x - 1) == 255", "0"),
            ("x == 255 && x + 1 == 0", "255"),
            ("x * x == 3", "16"),
            ("x + 255u8 == 1", "1"),
            ("255u8 + 1 == 0", "0"),
            ("u64::MAX * u64::MAX == 1", "0"),
            ("(0 - 2147483647 - 1) % (0 - 1) == 0", "0"),
            ("1u8 / 0 == 0", "0"),
            ("1 % 0 == 1", "0"),
            ("1u8 - 2 == 255", "0"),
        ] {
            let (inputs, satisfiable) = panics(check("x: u8", &[expr]));
            assert_eq!(inputs, [("x".into(), x.into())], "{expr}");
            assert_eq!(satisfiable, Some(false), "{expr}");
        }
        for params in [
            "x: &u8",
            "x: Wrapper",
            "x: u8, x: u8",
            "r#x: u8",
            "mut x: u8",
        ] {
            assert!(
                matches!(check(params, &["false"]), Status::Unknown(_)),
                "{params}"
            );
        }
        let gated = "#[cfg_attr(test, hax_lib::requires(false))] fn f(x: u8) -> u8 { x }";
        assert!(matches!(
            analyze(&syn::parse_str(gated).unwrap()),
            Status::Unknown(_)
        ));
    }

    #[test]
    fn short_circuiting_and_constant_folding_obey_the_contextual_width() {
        let sig = "x: u8";
        for expr in [
            "false && x / 0 == 0",
            "false && 255u8 + 1 == 0",
            "if false { 1 / 0 == 0 } else { false }",
            "(1 - 2) > 0",
            "x > 250 + 5",
            "!0u8 != 255",
        ] {
            let result = check(sig, &[expr]);
            assert!(
                matches!(result, Status::Impossible(_)),
                "{expr}: {result:?}"
            );
        }
        for expr in [
            "true || 1 / 0 == 0",
            "x == 0 || x - 1 == 4",
            "if true { true } else { x / 0 > 1 }",
        ] {
            assert_eq!(witness(check(sig, &[expr]))[0].1, "0");
        }
        assert_eq!(witness(check(sig, &["x == 250 + 5"]))[0].1, "255");
        assert_eq!(witness(check(sig, &["x == !0"]))[0].1, "255");
        assert_eq!(witness(check(sig, &["x < 255 && x + 1 == 4"]))[0].1, "3");
        assert_eq!(witness(check(sig, &["x != 0 && 1 / x == 1"]))[0].1, "1");
        assert_eq!(panics(check(sig, &["1 / 0 == 0 && false"])).1, Some(false));
    }

    #[test]
    fn a_true_input_does_not_excuse_a_fault_on_another_input() {
        type Faults<'a> = &'a dyn Fn(i128, bool) -> bool;
        for ty in ["u8", "u16", "u32", "u64"] {
            let sig = format!("x: {ty}, flag: bool");
            let max = Ty::unsigned(ty).unwrap().bounds().1;
            let faults: [(&str, Faults); 10] = [
                ("x + 1 > 0", &|x, _| x == max),
                ("x - 1 == 0", &|x, _| x == 0),
                ("x * x == 1", &|x, _| x * x > max),
                ("1 / x == 1", &|x, _| x == 0),
                ("flag || x % x == 0", &|x, flag| !flag && x == 0),
                ("if flag { true } else { x + 1 == 1 }", &|x, flag| {
                    !flag && x == max
                }),
                ("x != 17 || 1 / (x - 17) == 0", &|x, _| x == 17),
                (
                    "x != 17 || 1 / (if x == 17 { 0 } else { 1 }) == 1",
                    &|x, _| x == 17,
                ),
                ("x == 0 || (x == 123 && 1 / 0 == 1)", &|x, _| x == 123),
                ("x % 5 != 1 || 1 / 0 == 1", &|x, _| x % 5 == 1),
            ];
            for (expr, faults) in faults {
                let (inputs, satisfiable) = panics(check(&sig, &[expr]));
                let (x, flag) = (inputs[0].1.parse(), inputs[1].1.parse());
                assert!(faults(x.unwrap(), flag.unwrap()), "{sig} {expr} {inputs:?}");
                assert_eq!(satisfiable, Some(true), "{sig} {expr}");
            }
            for expr in [
                format!("x < {ty}::MAX && x + 1 > 0"),
                format!("x == {ty}::MAX || x + 1 > 0"),
                format!("if x != {ty}::MAX {{ x + 1 > x }} else {{ true }}"),
                "if x == 0 { true } else { x - 1 < x }".into(),
                "x == 0 || 1 % x <= 1".into(),
                "x != 0 && 1 / x == 1".into(),
                "x % 2 + 1 > 0".into(),
                "!x != 0 && 1 / !x == 1".into(),
            ] {
                assert!(
                    matches!(check(&sig, &[&expr]), Status::Witness(_)),
                    "{sig} {expr}"
                );
            }
        }
        // The divisor spans zero in the i32 fallback domain, even though its
        // endpoints are nonzero. The other expression reaches MIN % -1.
        for expr in [
            "1 / (if b { 0 - 1 } else if c { 0 } else { 1 }) == 1",
            "b || (0 - 2147483647 - 1) % (if c { 0 - 1 } else { 1 }) == 0",
        ] {
            let (inputs, satisfiable) = panics(check("b: bool, c: bool", &[expr]));
            let values: Vec<_> = inputs.iter().map(|(_, value)| value.as_str()).collect();
            assert_eq!(
                (&*values, satisfiable),
                (&["false", "true"][..], Some(true))
            );
        }
    }

    #[test]
    fn only_exhaustive_arithmetic_can_rule_out_a_solution() {
        // 50 need not be one of the order representatives near 2, 100 or 127.
        let expr = "x <= 127 && x * 2 == 100";
        assert_eq!(witness(check("x: u8", &[expr]))[0].1, "50");
        let impossible = "x <= 127 && x * 2 == 7";
        assert!(matches!(
            check("x: u8", &[impossible]),
            Status::Impossible(_)
        ));
        // A capped search on the wider input cannot exclude another value.
        assert_eq!(
            check("x: u32", &[impossible]),
            Status::Unknown(ARITHMETIC.into())
        );
        assert_eq!(check("x: u32", &[expr]), Status::Unknown(ARITHMETIC.into()));
        // The same holds next to an input that overflows.
        assert_eq!(panics(check("x: u8", &["x * 2 == 7"])).1, Some(false));
        assert_eq!(panics(check("x: u32", &["x * 2 == 7"])).1, None);
        assert_eq!(panics(check("x: u32", &["x * 2 == 100"])).1, None);
    }

    #[test]
    fn guard_refinement_handles_wide_arguments_without_enumerating_them() {
        let sig = "x: u64, y: u64";
        for expr in [
            "x == 0 && x + y > 0",
            "x > 0 || x + y > 0",
            "if x == 0 { x + y > 0 } else { false }",
        ] {
            let inputs = witness(check(sig, &[expr]));
            assert_eq!(inputs, [("x".into(), "0".into()), ("y".into(), "1".into())]);
        }
        assert!(matches!(
            check(sig, &["x != x && 1 / 0 == 0"]),
            Status::Impossible(_)
        ));
        assert!(matches!(check(sig, &["x - x == 0"]), Status::Witness(_)));
    }

    #[test]
    fn safe_intervals_cover_interior_values_and_exclude_faults() {
        // Compare the bound calculation with every concrete pair, including
        // interior zeros, overlapping ranges and both signs of remainder.
        for (ty, start) in [
            (Ty::Inferred, -3),
            (Ty::Unsigned(8), 0),
            (Ty::Unsigned(8), 249),
        ] {
            let intervals: Vec<_> = (start..=start + 6)
                .flat_map(|lo| (lo..=start + 6).map(move |hi| Interval(lo, hi)))
                .collect();
            for symbol in ["+", "-", "*", "/", "%", "==", "!=", "<", "<=", ">", ">="] {
                let op = syn::parse_str::<BinOp>(symbol).unwrap();
                let out = if matches!(symbol, "+" | "-" | "*" | "/" | "%") {
                    ty
                } else {
                    Ty::Bool
                };
                for &lhs in &intervals {
                    for &rhs in &intervals {
                        if let Some(Interval(lo, hi)) = lhs.apply(op, rhs, out) {
                            for x in lhs.0..=lhs.1 {
                                for y in rhs.0..=rhs.1 {
                                    let actual = binary(op, x, y, out);
                                    assert!(
                                        actual.is_some_and(|n| (lo..=hi).contains(&n)),
                                        "{x} {symbol} {y} produced {actual:?} outside {lo}..={hi}"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn exhausted_search_and_large_inputs_have_no_verdict() {
        let sig = (0..15)
            .map(|i| format!("b{i}: bool"))
            .collect::<Vec<_>>()
            .join(", ");
        let expr = (0..15)
            .map(|i| format!("(b{i} || !b{i}) && "))
            .collect::<String>()
            + "false";
        assert_eq!(check(&sig, &[&expr]), Status::Unknown(LIMIT.into()));
        let deep = format!(
            "{}true{}",
            "(".repeat(MAX_DEPTH + 1),
            ")".repeat(MAX_DEPTH + 1)
        );
        let wide = "true && ".repeat(MAX_TOKENS) + "true";
        let unary = "!".repeat(MAX_DEPTH + 1) + "true";
        for expr in [deep, wide, unary] {
            assert_eq!(check("x: u8", &[&expr]), Status::Unknown(LIMIT.into()));
        }
        let args = (0..=MAX_PARAMS)
            .map(|i| format!("x{i}: u8"))
            .collect::<Vec<_>>()
            .join(", ");
        assert_eq!(check(&args, &["true"]), Status::Unknown(LIMIT.into()));
        let deep_false = format!(
            "{}false{}",
            "(".repeat(MAX_DEPTH + 1),
            ")".repeat(MAX_DEPTH + 1)
        );
        assert_eq!(check(&args, &[&deep_false]), Status::Unknown(LIMIT.into()));
        let wide_false = "false || ".repeat(MAX_TOKENS) + "false";
        assert_eq!(check(&args, &[&wide_false]), Status::Unknown(LIMIT.into()));
    }

    proptest! {
        #![proptest_config(ProptestConfig {
            cases: 96,
            rng_seed: RngSeed::Fixed(0x707265636f6e64),
            failure_persistence: None,
            ..ProptestConfig::default()
        })]

        #[test]
        fn order_check_agrees_with_exhaustive_native_inputs(
            a in any::<u8>(), b in any::<u8>(), c in any::<u8>(), d in any::<u8>(),
        ) {
            let expr = format!("((gate && x >= {a}) || (!gate && x == {b})) && x != {c}
                && (if gate {{ x < y }} else {{ x == y }}) && y <= {d}");
            let holds = |x: u8, y: u8, gate: bool| {
                ((gate && x >= a) || (!gate && x == b)) && x != c
                    && (if gate { x < y } else { x == y }) && y <= d
            };
            let exists = [false, true].into_iter().any(|g| {
                (u8::MIN..=u8::MAX).any(|x| (u8::MIN..=u8::MAX).any(|y| holds(x, y, g)))
            });
            match check("x: u8, y: u8, gate: bool", &[&expr]) {
                Status::Impossible(_) => prop_assert!(!exists, "{expr}"),
                Status::Witness(inputs) => {
                    prop_assert!(exists);
                    prop_assert!(holds(
                        inputs[0].1.parse().unwrap(), inputs[1].1.parse().unwrap(), inputs[2].1.parse().unwrap()
                    ), "{expr} {inputs:?}");
                }
                other => prop_assert!(false, "{expr}: {other:?}"),
            }
        }

        #[test]
        fn byte_arithmetic_agrees_with_checked_rust_on_every_input(
            n in any::<u8>(), target in any::<u8>(), limit in any::<u8>(), op in 0..5usize,
        ) {
            let symbol = ["+", "-", "*", "/", "%"][op];
            let expr = format!("x <= {limit} && x {symbol} {n} == {target}");
            let holds = |x: u8| {
                if x > limit {
                    return Some(false);
                }
                let value = match symbol {
                    "+" => x.checked_add(n),
                    "-" => x.checked_sub(n),
                    "*" => x.checked_mul(n),
                    "/" => x.checked_div(n),
                    _ => x.checked_rem(n),
                };
                value.map(|v| v == target)
            };
            let exists = (0..=u8::MAX).try_fold(false, |found, x| {
                holds(x).map(|hit| found || hit)
            });
            match check("x: u8", &[&expr]) {
                Status::Witness(inputs) => {
                    prop_assert_eq!(exists, Some(true), "{}", expr);
                    let x: u8 = inputs[0].1.parse().unwrap();
                    prop_assert_eq!(holds(x), Some(true), "{}", expr);
                }
                Status::Impossible(_) => prop_assert_eq!(exists, Some(false), "{}", expr),
                Status::Panics { inputs, satisfiable } => {
                    prop_assert_eq!(exists, None, "{}", expr);
                    let x: u8 = inputs[0].1.parse().unwrap();
                    prop_assert_eq!(holds(x), None, "{} x={}", expr, x);
                    let other = (0..=u8::MAX).any(|x| holds(x) == Some(true));
                    prop_assert_eq!(satisfiable, Some(other), "{}", expr);
                }
                other => prop_assert!(false, "{expr}: {other:?}"),
            }
        }
    }
}
