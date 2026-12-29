//! Read a pure prefix of a precondition as hints for bounded draws. This
//! never evaluates a contract or decides whether an input is admissible.
//! In particular, nothing after an unknown call or a possible panic can
//! constrain the inputs on which that call or arithmetic is tested.
pub mod plan;

use super::harness::choices::MAX_LENGTH;
pub use plan::{Generation, Kind, Plan};
use plan::{NOTHING, Number, Op, Rule, Term, ZERO};
use syn::{BinOp, Expr, Lit, RangeLimits, Type, UnOp};

/// Bound both the initial analysis and the cost of each generated input.
const PARAMETERS: usize = 32;
const RULES: usize = 64;

impl Kind {
    pub fn integer(name: &str) -> Option<Self> {
        let bits = match name.get(1..)? {
            "8" => 8,
            "16" => 16,
            "32" => 32,
            "64" => 64,
            "128" => 128,
            "size" => usize::BITS,
            _ => return None,
        };
        match name.as_bytes().first()? {
            b'u' => Some(Self::Unsigned(bits)),
            b'i' => Some(Self::Signed(bits)),
            _ => None,
        }
    }
}

pub fn analyze(expr: &Expr, params: &[(&str, Kind)]) -> Plan {
    analyze_in(expr, params, &[])
}

pub fn analyze_in(expr: &Expr, params: &[(&str, Kind)], shadowed: &[&str]) -> Plan {
    let mut reader = Reader {
        params,
        shadowed,
        plan: Plan {
            kinds: params.iter().map(|(_, kind)| *kind).collect(),
            rules: Vec::new(),
            complete: false,
        },
    };
    reader.plan.complete = params.len() <= PARAMETERS && reader.read(expr).is_some();
    reader.plan
}

struct Reader<'a> {
    params: &'a [(&'a str, Kind)],
    shadowed: &'a [&'a str],
    plan: Plan,
}

fn inner(mut expr: &Expr) -> &Expr {
    loop {
        expr = match expr {
            Expr::Paren(p) => &p.expr,
            Expr::Group(g) => &g.expr,
            _ => return expr,
        };
    }
}

/// A primitive parameter, its length or an integer constant. An unsuffixed
/// literal acquires its type from the other operand.
#[derive(Clone, Copy)]
struct Atom(Term, Option<Kind>);

impl Reader<'_> {
    fn integer(&self, name: &str) -> Option<Kind> {
        if self.shadowed.contains(&name) {
            return None;
        }
        Kind::integer(name)
    }

    fn param(&self, expr: &Expr) -> Option<(usize, Kind)> {
        let Expr::Path(path) = inner(expr) else {
            return None;
        };
        let name = path.path.get_ident()?;
        let i = self.params.iter().position(|(p, _)| name == p)?;
        Some((i, self.params[i].1))
    }

    fn collection(&self, expr: &Expr) -> Option<Term> {
        let (i, kind) = self.param(expr)?;
        (kind == Kind::Length).then_some(Term::Param(i))
    }

    fn atom(&self, expr: &Expr) -> Option<Atom> {
        let expr = inner(expr);
        if let Some((i, kind @ (Kind::Unsigned(_) | Kind::Signed(_)))) = self.param(expr) {
            return Some(Atom(Term::Param(i), Some(kind)));
        }
        let literal = |n, kind| Some(Atom(Term::Literal(n), kind));
        let cast = |source: &Expr, name: &str| {
            let Atom(term, _) = self.atom(source)?;
            let dest = self.integer(name)?;
            // Narrowing and signed casts can change the value. Only keep
            // an identity conversion, considering earlier guards.
            let before = term.span(&self.plan.bounds()?);
            dest.bounds()
                .contains(before)
                .then_some(Atom(term, Some(dest)))
        };
        match expr {
            Expr::Unary(u) if matches!(u.op, UnOp::Deref(_)) => {
                let (i, kind @ (Kind::Unsigned(_) | Kind::Signed(_))) = self.param(&u.expr)? else {
                    return None;
                };
                Some(Atom(Term::Param(i), Some(kind)))
            }
            Expr::Lit(l) => match &l.lit {
                Lit::Int(n) => {
                    literal(Number(0, n.base10_parse().ok()?), Kind::integer(n.suffix()))
                }
                _ => None,
            },
            Expr::Unary(u) if matches!(u.op, UnOp::Neg(_)) => {
                let Expr::Lit(l) = inner(&u.expr) else {
                    return None;
                };
                let Lit::Int(n) = &l.lit else { return None };
                let magnitude = Number(0, n.base10_parse().ok()?);
                literal(ZERO.minus(magnitude), Kind::integer(n.suffix()))
            }
            Expr::Path(p) if p.qself.is_none() && p.path.segments.len() == 2 => {
                let kind = self.integer(&p.path.segments[0].ident.to_string())?;
                let value = match p.path.segments[1].ident.to_string().as_str() {
                    "MIN" => kind.bounds().lo,
                    "MAX" => kind.bounds().hi,
                    _ => return None,
                };
                literal(value, Some(kind))
            }
            // MAX / 2 is a common way of bounding both addends. Do not
            // turn division by a parameter or by zero into a constraint.
            Expr::Binary(b) if matches!(b.op, BinOp::Div(_)) => {
                let Atom(Term::Literal(Number(0, n)), left) = self.atom(&b.left)? else {
                    return None;
                };
                let Atom(Term::Literal(Number(0, d)), right) = self.atom(&b.right)? else {
                    return None;
                };
                literal(Number(0, n.checked_div(d)?), left.or(right))
            }
            Expr::MethodCall(m) if m.method == "len" && m.args.is_empty() => Some(Atom(
                self.collection(&m.receiver)?,
                Some(Kind::Unsigned(usize::BITS)),
            )),
            Expr::Cast(c) => {
                let Type::Path(ty) = &*c.ty else { return None };
                cast(&c.expr, &ty.path.get_ident()?.to_string())
            }
            Expr::Call(c) if c.args.len() == 1 => {
                let Expr::Path(path) = inner(&c.func) else {
                    return None;
                };
                let parts = &path.path.segments;
                if path.qself.is_some() || parts.len() != 2 || parts[1].ident != "from" {
                    return None;
                }
                cast(&c.args[0], &parts[0].ident.to_string())
            }
            _ => None,
        }
    }

    /// Translate addition or subtraction only after checking that the
    /// original operation fits its Rust type *before* this comparison.
    fn arithmetic(&self, expr: &Expr, op: Op, other: Atom) -> Option<Rule> {
        let Expr::Binary(bin) = inner(expr) else {
            return None;
        };
        let Atom(a, left) = self.atom(&bin.left)?;
        let Atom(b, right) = self.atom(&bin.right)?;
        let ty = left.or(right).or(other.1)?.bounds();
        let domains = self.plan.bounds()?;
        let (x, y) = (a.span(&domains), b.span(&domains));
        match bin.op {
            BinOp::Add(_) => {
                // A previous a <= MAX - b also bounds a + b even when
                // independently taking both maxima would overflow.
                let sum = x.plus(y);
                let guarded = self.plan.rules.iter().any(|&Rule(p, q, op, total)| {
                    ((p, q) == (a, b) || (p, q) == (b, a))
                        && matches!(op, Op::Le | Op::Lt | Op::Eq)
                        && total.span(&domains).hi <= ty.hi
                });
                (ty.contains(sum) || (sum.lo >= ty.lo && guarded))
                    .then_some(Rule(a, b, op, other.0))
            }
            BinOp::Sub(_) => {
                let diff = x.minus(y);
                let ordered = self.plan.rules.iter().any(|&Rule(p, q, op, r)| {
                    q == NOTHING
                        && ((p == a && r == b && matches!(op, Op::Ge | Op::Gt | Op::Eq))
                            || (p == b && r == a && matches!(op, Op::Le | Op::Lt | Op::Eq)))
                });
                (ty.contains(diff) || (diff.hi <= ty.hi && ordered)).then_some(Rule(
                    other.0,
                    b,
                    op.reverse(),
                    a,
                ))
            }
            _ => None,
        }
    }

    fn comparison(&self, lhs: &Expr, op: Op, rhs: &Expr) -> Option<Rule> {
        match (self.atom(lhs), self.atom(rhs)) {
            (Some(a), Some(b)) => Some(Rule(a.0, NOTHING, op, b.0)),
            (None, Some(b)) => self.arithmetic(lhs, op, b),
            (Some(a), None) => self.arithmetic(rhs, op.reverse(), a),
            _ => None,
        }
    }

    /// The unsigned checked operations have a single necessary and
    /// sufficient bound. A signed operation can overflow at either end.
    fn checked(&self, expr: &Expr) -> Option<Rule> {
        let Expr::MethodCall(call) = inner(expr) else {
            return None;
        };
        if call.args.len() != 1 || call.turbofish.is_some() {
            return None;
        }
        let Atom(a, Some(kind @ Kind::Unsigned(_))) = self.atom(&call.receiver)? else {
            return None;
        };
        let Atom(b, right) = self.atom(&call.args[0])?;
        if right.is_some_and(|ty| ty != kind) {
            return None;
        }
        if call.method == "checked_add" {
            Some(Rule(a, b, Op::Le, Term::Literal(kind.bounds().hi)))
        } else if call.method == "checked_sub" {
            Some(Rule(a, NOTHING, Op::Ge, b))
        } else {
            None
        }
    }

    fn read(&mut self, expr: &Expr) -> Option<()> {
        if self.plan.rules.len() >= RULES {
            return None;
        }
        let expr = inner(expr);
        let rule = match expr {
            Expr::Binary(bin) => {
                let op = match bin.op {
                    BinOp::And(_) => {
                        self.read(&bin.left)?;
                        return self.read(&bin.right);
                    }
                    BinOp::Lt(_) => Op::Lt,
                    BinOp::Le(_) => Op::Le,
                    BinOp::Gt(_) => Op::Gt,
                    BinOp::Ge(_) => Op::Ge,
                    BinOp::Eq(_) => Op::Eq,
                    BinOp::Ne(_) => Op::Ne,
                    _ => return None,
                };
                self.comparison(&bin.left, op, &bin.right)?
            }
            Expr::MethodCall(m) if m.method == "is_some" && m.args.is_empty() => {
                self.checked(&m.receiver)?
            }
            Expr::MethodCall(m) if m.method == "contains" && m.args.len() == 1 => {
                let Expr::Range(range) = inner(&m.receiver) else {
                    return None;
                };
                let Expr::Reference(arg) = inner(&m.args[0]) else {
                    return None;
                };
                let high = match range.limits {
                    RangeLimits::HalfOpen(_) => Op::Lt,
                    RangeLimits::Closed(_) => Op::Le,
                };
                match (&range.start, &range.end) {
                    (Some(lo), None) => self.comparison(&arg.expr, Op::Ge, lo)?,
                    (None, Some(hi)) => self.comparison(&arg.expr, high, hi)?,
                    (Some(lo), Some(hi)) if self.plan.rules.len() + 1 < RULES => {
                        // Read both before adding either. The range itself
                        // has to be evaluated before it can constrain arg.
                        let min = self.comparison(&arg.expr, Op::Ge, lo)?;
                        let max = self.comparison(&arg.expr, high, hi)?;
                        self.plan.rules.push(min);
                        max
                    }
                    _ => return None,
                }
            }
            _ => {
                let (expr, op) = match expr {
                    Expr::Unary(u) if matches!(u.op, UnOp::Not(_)) => (inner(&u.expr), Op::Gt),
                    _ => (expr, Op::Eq),
                };
                let Expr::MethodCall(m) = expr else {
                    return None;
                };
                if m.method != "is_empty" || !m.args.is_empty() {
                    return None;
                }
                Rule(self.collection(&m.receiver)?, NOTHING, op, NOTHING)
            }
        };
        self.plan.rules.push(rule);
        Some(())
    }
}

#[cfg(test)]
mod tests;
