//! A bounded non-vacuity check on an already selected function or wrapper.
//! This never edits a contract, runs user code, or proves a Lean theorem.
use proc_macro2::{TokenStream, TokenTree};
use std::collections::HashMap;
use syn::{BinOp, Block, Expr, FnArg, ItemFn, Lit, Meta, Pat, Stmt, Type, UnOp};

/// Bounded Rust-side check of the stated input assumptions. This does not
/// establish an existence theorem in Lean or a property of the function body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Status {
    /// No explicit requires clause.
    Absent,
    /// No possible input in the supported comparison domain.
    Impossible(String),
    /// One checked scalar assignment in declaration order. Whole-receiver
    /// getters list the scalar fields, leaving independent enum fields free.
    Witness(Vec<(String, String)>),
    /// Satisfiability could not be established. Any proof remains conditional.
    Unknown(String),
}

impl Status {
    pub(crate) fn json(&self) -> serde_json::Value {
        use serde_json::json;
        match self {
            Self::Absent => json!({"status": "absent"}),
            Self::Impossible(reason) => json!({"status": "impossible", "reason": reason}),
            Self::Witness(inputs) => json!({
                "status": "witness",
                "inputs": inputs.iter().map(|(name, value)| json!({"name": name, "value": value})).collect::<Vec<_>>()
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
            Self::Witness(inputs) => {
                f.write_str("precondition=witness")?;
                for (name, value) in inputs {
                    write!(f, " {name}={value}")?;
                }
                Ok(())
            }
        }
    }
}

const MAX_PARAMS: usize = 32;
const MAX_TOKENS: usize = 256;
const MAX_DEPTH: usize = 32;
const MAX_STEPS: usize = 65_536;
const CONSTANT_FALSE: &str = "requires contains a constant false condition";
const LIMIT: &str = "precondition analysis limit reached";
const TYPES: &str = "unsupported or inconsistent precondition types";
const SYNTAX: &str = "unsupported precondition syntax";
const ARITHMETIC: &str = "arithmetic is outside the complete comparison check";
const UNDEFINED: &str = "overflow or division by zero while checking a precondition";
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

fn inspect(
    f: &ItemFn,
    parameter_count: usize,
    parameters: impl FnOnce() -> Check<Vec<Param>>,
) -> Check<Status> {
    let mut tokens = MAX_TOKENS;
    let mut clauses = Vec::new();
    for attr in &f.attrs {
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
    let domains = representatives(&params, &cuts);
    let mut trial = Trial {
        values: vec![None; params.len()],
        remaining: MAX_STEPS,
        incomplete: None,
    };
    if search(&predicates, &params, &domains, &mut trial)? {
        // The search assigns arguments on demand. Zero is valid for every
        // argument skipped by a short-circuiting expression.
        let inputs = params
            .iter()
            .zip(trial.values)
            .map(|(p, value)| {
                let n = value.unwrap_or(0);
                let text = if p.ty == Ty::Bool {
                    (n != 0).to_string()
                } else {
                    n.to_string()
                };
                (p.name.clone(), text)
            })
            .collect();
        Ok(Status::Witness(inputs))
    } else if let Some(reason) = trial.incomplete {
        Err(reason)
    } else {
        let reason = if predicates
            .iter()
            .any(|p| matches!(p.node, Node::Literal(0)))
        {
            CONSTANT_FALSE
        } else {
            "no input satisfies all requires under the declared scalar bounds and comparisons"
        };
        Ok(Status::Impossible(reason.into()))
    }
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
    let mut params = Vec::new();
    for input in &f.sig.inputs {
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
struct Term {
    ty: Ty,
    node: Node,
}

enum Node {
    Literal(i128),
    Parameter(usize),
    Not(Box<Term>),
    Binary(BinOp, Box<Term>, Box<Term>),
    If(Box<Term>, Box<Term>, Box<Term>),
}

fn tail(block: &Block) -> Check<&Expr> {
    match block.stmts.as_slice() {
        [Stmt::Expr(e, None)] => Ok(e),
        _ => Err("precondition block may introduce local bindings or effects"),
    }
}

impl Term {
    fn parse(expr: &Expr, params: &[Param], depth: usize) -> Check<Self> {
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
                (ty, Node::Binary(e.op, left, right))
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
            Node::Binary(op, a, b) => {
                let inputs = if self.ty == Ty::Bool {
                    a.ty.common(b.ty)?
                } else {
                    self.ty
                };
                a.resolve(inputs, cuts)?;
                b.resolve(inputs, cuts)?;
                a.literal()
                    .zip(b.literal())
                    .and_then(|(x, y)| binary(*op, x, y, self.ty))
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

    fn eval(&self, trial: &mut Trial) -> Result<i128, Stop> {
        trial.remaining = trial.remaining.checked_sub(1).ok_or(Stop::Limit)?;
        match &self.node {
            Node::Literal(n) => Ok(*n),
            Node::Parameter(i) => trial.values[*i].ok_or(Stop::Need(*i)),
            Node::If(cond, yes, no) => {
                if cond.eval(trial)? == 1 {
                    yes.eval(trial)
                } else {
                    no.eval(trial)
                }
            }
            Node::Not(inner) => {
                let x = inner.eval(trial)?;
                if self.ty != Ty::Bool {
                    trial.incomplete.get_or_insert(ARITHMETIC);
                }
                Ok(invert(self.ty, x))
            }
            Node::Binary(op, a, b) => {
                let x = a.eval(trial)?;
                if (matches!(op, BinOp::And(_)) && x == 0) || (matches!(op, BinOp::Or(_)) && x == 1)
                {
                    return Ok(x);
                }
                let y = b.eval(trial)?;
                if self.ty != Ty::Bool {
                    trial.incomplete.get_or_insert(ARITHMETIC);
                }
                binary(*op, x, y, self.ty).ok_or(Stop::Undefined)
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

// Completeness for order comparisons: in each open gap between consecutive
// constants, an assignment to k variables can use at most k distinct values.
// Replace them in order by the first k values of the gap. Every comparison,
// including comparisons between variables, and therefore control flow, is
// unchanged. Arithmetic on a variable invalidates that argument. Once such
// an operation is reached we can still find a witness, never prove absence.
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
    values: Vec<Option<i128>>,
    remaining: usize,
    incomplete: Option<&'static str>,
}

enum Stop {
    Need(usize),
    Undefined,
    Limit,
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
            Ok(1) => {}
            Ok(_) => return Ok(false),
            Err(Stop::Limit) => return Err(LIMIT),
            Err(Stop::Undefined) => {
                trial.incomplete = Some(UNDEFINED);
                return Ok(false);
            }
            Err(Stop::Need(i)) => {
                for &value in &domains[&params[i].ty] {
                    trial.values[i] = Some(value);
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
            "x == 0 && (x - 1) == 255",
            "x == 255 && x + 1 == 0",
            "x * x == 3",
            "x + 255u8 == 1",
            "255u8 + 1 == 0",
            "u64::MAX * u64::MAX == 1",
            "(0 - 2147483647 - 1) % (0 - 1) == 0",
            "1u8 / 0 == 0",
            "1 % 0 == 1",
            "1u8 - 2 == 255",
            "{ let x = 9; x == 1 }",
            "if x == 1 { let x = false; x } else { false }",
            "unknown == x",
            "x >",
        ] {
            let result = check("x: u8", &[expr]);
            assert!(matches!(result, Status::Unknown(_)), "{expr}: {result:?}");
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
        assert_eq!(witness(check(sig, &["x + 1 == 4"]))[0].1, "3");
        assert_eq!(witness(check(sig, &["x != 0 && 1 / x == 1"]))[0].1, "1");
        // The first candidate faults. The second is still a valid witness.
        assert_eq!(witness(check(sig, &["1 / x == 1"]))[0].1, "1");
        assert!(matches!(
            check(sig, &["1 / 0 == 0 && false"]),
            Status::Unknown(_)
        ));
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
        fn arithmetic_witnesses_are_real_checked_inputs(n in any::<u8>(), target in any::<u8>()) {
            let expr = format!("x + {n} == {target}");
            match check("x: u8", &[&expr]) {
                Status::Witness(inputs) => {
                    let x: u8 = inputs[0].1.parse().unwrap();
                    prop_assert_eq!(x.checked_add(n), Some(target));
                }
                Status::Unknown(_) => {}
                other => prop_assert!(false, "{expr}: {other:?}"),
            }
        }
    }
}
