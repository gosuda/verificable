//! The same bounded draws run in Cases and in standalone test programs.
//! Only parameter positions and integer constants cross into the program.
use super::MAX_LENGTH;

/// How the precondition guides candidate generation. Every candidate still
/// goes through the original Rust predicate, including independent probes.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Generation {
    /// Build candidates for the whole condition.
    Direct,
    /// Build candidates for a prefix of the condition.
    Partial,
    /// Use ordinary inputs and filter with the condition.
    Filter,
}

impl Generation {
    /// Stable spelling used in test reports.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::Partial => "partial",
            Self::Filter => "filter",
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Kind {
    Unsigned(u32),
    Signed(u32),
    Length,
    Other,
}

/// Include both extremes and opposing extremes for pairs of parameters.
/// A parameter's position can change without hiding an underflow at zero.
pub fn boundary(edge: usize, index: usize, max: u128) -> u128 {
    match edge {
        0 => 0,
        1 => max,
        2 => max.min(1),
        3 => max.saturating_sub(1),
        _ if ((index >> ((edge - 4) / 2)) + edge).is_multiple_of(2) => 0,
        _ => max,
    }
}

/// Number of boundary rows covering each pair in either direction.
pub fn probes(params: usize) -> usize {
    4 + 2 * params.clamp(1, 32).next_power_of_two().ilog2() as usize
}

impl Kind {
    /// An independent argument can be signed even if all the inferred bounds
    /// concern unsigned arguments. Include MIN both with and without the prefix.
    pub fn independent(self, edge: usize, index: usize) -> Option<u128> {
        let span = self.bounds();
        let n = boundary(edge, index, span.hi.1);
        Some(match self {
            Kind::Other => return None,
            Kind::Signed(_) if edge == 2 => 0,
            Kind::Signed(_) if edge == 3 => (-1i128) as u128,
            Kind::Signed(_) if n == 0 => span.lo.1,
            _ => n,
        })
    }

    pub fn bounds(self) -> Span {
        let (lo, hi) = match self {
            Self::Unsigned(bits) => (ZERO, Number(0, u128::MAX >> (128 - bits))),
            Self::Signed(bits) => {
                let half = Number(0, 1 << (bits - 1));
                (ZERO.minus(half), half.minus(ONE))
            }
            Self::Length => (ZERO, Number(0, MAX_LENGTH as u128)),
            Self::Other => (ZERO, ZERO),
        };
        Span { lo, hi }
    }
}

/// A signed high word leaves room for the sum or difference of any two
/// primitive integers and a strict bound one step beyond either endpoint.
/// The low word alone casts back to the original Rust type.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Number(pub i8, pub u128);
pub const ZERO: Number = Number(0, 0);
const ONE: Number = Number(0, 1);

impl Number {
    pub fn plus(self, rhs: Self) -> Self {
        let (low, carry) = self.1.overflowing_add(rhs.1);
        Self(self.0 + rhs.0 + i8::from(carry), low)
    }

    pub fn minus(self, rhs: Self) -> Self {
        let (low, borrow) = self.1.overflowing_sub(rhs.1);
        Self(self.0 - rhs.0 - i8::from(borrow), low)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Span {
    pub lo: Number,
    pub hi: Number,
}

impl Span {
    fn single(value: Number) -> Self {
        Self {
            lo: value,
            hi: value,
        }
    }

    pub fn contains(self, other: Span) -> bool {
        self.lo <= other.lo && other.hi <= self.hi
    }

    pub fn plus(self, other: Self) -> Self {
        Self {
            lo: self.lo.plus(other.lo),
            hi: self.hi.plus(other.hi),
        }
    }

    pub fn minus(self, other: Self) -> Self {
        Self {
            lo: self.lo.minus(other.hi),
            hi: self.hi.minus(other.lo),
        }
    }

    fn restrict(&mut self, op: Op, other: Self) {
        match op {
            Op::Lt => self.hi = self.hi.min(other.hi.minus(ONE)),
            Op::Le => self.hi = self.hi.min(other.hi),
            Op::Gt => self.lo = self.lo.max(other.lo.plus(ONE)),
            Op::Ge => self.lo = self.lo.max(other.lo),
            Op::Eq => {
                self.lo = self.lo.max(other.lo);
                self.hi = self.hi.min(other.hi);
            }
            Op::Ne if other.lo == other.hi => {
                if self.lo == other.lo {
                    self.lo = self.lo.plus(ONE);
                }
                if self.hi == other.hi {
                    self.hi = self.hi.minus(ONE);
                }
            }
            Op::Ne => {}
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Term {
    Param(usize),
    Literal(Number),
}

impl Term {
    pub fn span(self, domains: &[Span]) -> Span {
        match self {
            Self::Param(i) => domains[i],
            Self::Literal(n) => Span::single(n),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Op {
    Lt,
    Le,
    Eq,
    Ne,
    Ge,
    Gt,
}

impl Op {
    pub fn reverse(self) -> Self {
        match self {
            Self::Lt => Self::Gt,
            Self::Le => Self::Ge,
            Self::Gt => Self::Lt,
            Self::Ge => Self::Le,
            op => op,
        }
    }
}

/// `a + b OP total`. A comparison has b = 0. For a subtraction in the
/// original condition the parser first checks that it cannot overflow.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Rule(pub Term, pub Term, pub Op, pub Term);
pub const NOTHING: Term = Term::Literal(ZERO);

impl Rule {
    /// Each of the three positions can constrain either of the others.
    fn bounds(self, domains: &[Span]) -> [(Term, Op, Span); 3] {
        let Self(a, b, op, total) = self;
        let (x, y, z) = (a.span(domains), b.span(domains), total.span(domains));
        [
            (a, op, z.minus(y)),
            (b, op, z.minus(x)),
            (total, op.reverse(), x.plus(y)),
        ]
    }
}

#[derive(Clone, Debug)]
pub struct Plan {
    pub kinds: Vec<Kind>,
    pub rules: Vec<Rule>,
    pub complete: bool,
}

impl Plan {
    pub fn generation(&self) -> Generation {
        if self.edges() == 0 {
            Generation::Filter
        } else if self.complete {
            Generation::Direct
        } else {
            Generation::Partial
        }
    }

    /// Number of constructed boundary rows, or zero when no value can be
    /// proposed. No contract runs while calculating these bounds.
    pub fn edges(&self) -> usize {
        let mut draws = 0;
        let values = self.draw(|_| {
            draws += 1;
            0
        });
        if values.iter().all(Option::is_none) {
            return 0;
        }
        // At the minimum total, a positive split can be forced to (1, 1).
        // At the maximum total, either part can take the larger share.
        if self.complete && draws == 1 {
            draws = 0;
            self.draw(|max| {
                draws += 1;
                max
            });
        }
        // Cross every pair inside the inferred bounds. An opaque suffix
        // can also depend on an argument without a bound of its own.
        if !self.complete || draws > 1 {
            probes(self.kinds.len())
        } else {
            4
        }
    }

    /// Propagate changed bounds, including across chains of comparisons.
    /// Cycles need not converge. Stop after bounded work and leave the
    /// verdict to Rust, even if no candidate could be constructed.
    fn refine(&self, domains: &mut [Span]) -> Option<()> {
        for _ in 0..=domains.len() {
            let mut changed = false;
            for rule in &self.rules {
                for (term, op, other) in rule.bounds(domains) {
                    let original = term.span(domains);
                    let mut span = original;
                    span.restrict(op, other);
                    if span.lo > span.hi {
                        return None;
                    }
                    if let Term::Param(i) = term {
                        changed |= span != original;
                        domains[i] = span;
                    }
                }
            }
            if !changed {
                break;
            }
        }
        Some(())
    }

    pub fn bounds(&self) -> Option<Vec<Span>> {
        let mut domains: Vec<_> = self.kinds.iter().map(|kind| kind.bounds()).collect();
        self.refine(&mut domains)?;
        Some(domains)
    }

    /// Draw offsets in the remaining intervals. Replaying smaller offsets
    /// recomputes dependent values instead of keeping stale bounds.
    pub fn draw(&self, mut pick: impl FnMut(u64) -> u64) -> Vec<Option<u128>> {
        self.draw_with(None, |max, _| pick(max))
    }

    /// A pair of arguments needs opposing extremes by argument position.
    /// Fixed values take no draws and 128-bit offsets can take two, so a
    /// draw number cannot identify an argument.
    pub fn draw_with(
        &self,
        edge: Option<usize>,
        mut pick: impl FnMut(u64, Option<u64>) -> u64,
    ) -> Vec<Option<u128>> {
        let mut values = self.choose(|i, max| {
            let preferred = edge.map(|row| boundary(row, i, max));
            let high = (max >> 64) as u64;
            let upper = if high == 0 {
                0
            } else {
                pick(high, preferred.map(|n| (n >> 64) as u64))
            };
            let lower = if upper == high { max as u64 } else { u64::MAX };
            u128::from(upper) << 64 | u128::from(pick(lower, preferred.map(|n| n as u64)))
        });
        if let Some(edge) = edge
            && values.iter().any(Option::is_some)
        {
            for (i, value) in values.iter_mut().enumerate() {
                *value = value.or_else(|| self.kinds[i].independent(edge, i));
            }
        }
        values
    }

    pub fn choose(&self, mut pick: impl FnMut(usize, u128) -> u128) -> Vec<Option<u128>> {
        let ordinary = || vec![None; self.kinds.len()];
        let Some(mut domains) = self.bounds() else {
            return ordinary();
        };
        let mut values = ordinary();
        let mut order = Vec::new();
        // Pick lengths before indices and totals before their parts. A
        // parameter's position in the signature must not decide feasibility.
        for &Rule(a, b, _, total) in &self.rules {
            for term in [total, a, b] {
                if let Term::Param(i) = term
                    && !order.contains(&i)
                {
                    order.push(i);
                }
            }
        }
        order.sort_by_key(|&i| {
            let total = self
                .rules
                .iter()
                .any(|r| r.1 != NOTHING && r.3 == Term::Param(i));
            (self.kinds[i] != Kind::Length, !total)
        });
        for i in order {
            let Span { lo, hi } = domains[i];
            // A fixed != bound can also fall inside the interval.
            let mut omitted = Vec::new();
            for rule in self.rules.iter().filter(|r| r.2 == Op::Ne) {
                for (term, _, other) in rule.bounds(&domains) {
                    if term == Term::Param(i)
                        && other.lo == other.hi
                        && lo <= other.lo
                        && other.lo <= hi
                    {
                        omitted.push(other.lo);
                    }
                }
            }
            omitted.sort_unstable();
            omitted.dedup();
            let Some(width) = hi.minus(lo).1.checked_sub(omitted.len() as u128) else {
                return ordinary();
            };
            let offset = if width == 0 {
                0
            } else {
                pick(i, width).min(width)
            };
            let mut n = lo.plus(Number(0, offset));
            for hole in omitted {
                if n >= hole {
                    n = n.plus(ONE);
                }
            }
            // Correlated bounds can rule out an endpoint, for instance
            // a <= b && b == c && a != c at the smallest b. Try nearby
            // points without consuming another draw or running user code.
            // Equal parts of a fixed total can meet only in the middle.
            let middle = lo.plus(Number(0, hi.minus(lo).1 / 2));
            let candidates = [
                n,
                n.plus(ONE),
                n.minus(ONE),
                lo,
                hi,
                middle,
                middle.plus(ONE),
            ];
            let selected = candidates.into_iter().find(|&value| {
                if value < lo || value > hi {
                    return false;
                }
                let mut next = domains.clone();
                next[i] = Span::single(value);
                if self.refine(&mut next).is_none() {
                    return false;
                }
                domains = next;
                true
            });
            let Some(selected) = selected else {
                return ordinary();
            };
            values[i] = Some(selected.1);
        }
        values
    }
}
