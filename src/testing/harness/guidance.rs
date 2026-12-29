//! Candidate proposals for one target. They only affect exploration and
//! related shrink attempts. Exhaustive enumeration, the actual check and
//! every replay consume ordinary v1 choices.
use super::{
    choices::{self, Deck, Hints, Proposal, Source},
    generation::{Generation, Kind, NOTHING, Number, Op, Plan, Rule, Term},
    rt::Target,
};

pub struct Guide {
    plan: Plan,
    shared: &'static [usize],
    calls: usize,
    /// Constructed boundary cases before the independent probes. Zero
    /// means the condition can only be used as a filter.
    edges: usize,
}

/// Signed choices alternate non-negative and negative values. A 128-bit
/// argument uses two consecutive words, most significant first.
fn proposal(kind: Kind, n: u128) -> Option<Proposal> {
    let encoded = match kind {
        Kind::Length => return Some(Proposal::Length(n as usize)),
        Kind::Other => return None,
        Kind::Unsigned(_) => n,
        Kind::Signed(_) => (n << 1) ^ ((n as i128 >> 127) as u128),
    };
    Some(match kind {
        Kind::Unsigned(128) | Kind::Signed(128) => {
            Proposal::Two((encoded >> 64) as u64, encoded as u64)
        }
        _ => Proposal::One(encoded as u64),
    })
}

/// Include both extremes and opposing extremes for pairs of parameters.
/// A parameter's position can change without hiding an underflow at zero.
fn boundary(edge: usize, index: usize, max: u128) -> u128 {
    match edge {
        0 => 0,
        1 => max,
        2 => max.min(1),
        3 => max.saturating_sub(1),
        _ if ((index >> ((edge - 4) / 2)) + edge).is_multiple_of(2) => 0,
        _ => max,
    }
}

impl Guide {
    pub fn new(target: &Target, scheduled: bool) -> Option<Self> {
        let plan = target.generation?();
        let mut draws = 0;
        let edges = if plan.generation() == Generation::Filter {
            0
        } else {
            plan.draw(|_| {
                draws += 1;
                0
            });
            if draws > 1 { 6 } else { 4 }
        };
        Some(Self {
            plan,
            edges,
            shared: target.shared,
            calls: if scheduled { 3 } else { 1 },
        })
    }

    /// Run independent probes even if constructed candidates already filled
    /// a small request. Only the original predicate may reject a probe.
    pub fn probes(&self) -> usize {
        if self.plan.kinds.iter().all(|k| *k == Kind::Other) {
            return 0;
        }
        let n = self.plan.kinds.len().clamp(1, 32);
        let raw = 4 + 2 * n.next_power_of_two().ilog2() as usize;
        raw + self.edges.max(1)
    }

    /// Ordinary probes do not impose any inferred relationship. In
    /// particular they can still panic while evaluating the precondition.
    fn probe(&self, source: &mut Source, edge: usize) {
        for (i, kind) in self.plan.kinds.iter().copied().enumerate() {
            let span = kind.bounds();
            let n = match (kind, boundary(edge, i, span.hi.1)) {
                (Kind::Signed(_), 0) => span.lo.1,
                (Kind::Signed(_), _) if edge == 2 => 0,
                (_, n) => n,
            };
            source.proposals.push(vec![proposal(kind, n); self.calls]);
        }
    }

    /// Draw unrelated arguments and vector elements as before. Several
    /// overlapping calls get their own values but see the same shared slice.
    fn apply(&self, source: &mut Source, edge: Option<usize>, mut pick: impl FnMut(u64) -> u64) {
        let mut plan = self.plan.clone();
        let mut proposals = vec![Vec::with_capacity(self.calls); plan.kinds.len()];
        for call in 0..self.calls {
            let values = plan.draw(&mut pick);
            for (i, value) in values.into_iter().enumerate() {
                let kind = plan.kinds[i];
                if call == 0
                    && self.calls > 1
                    && self.shared.contains(&i)
                    && let Some(n) = value
                {
                    let negative = matches!(kind, Kind::Signed(_)) && (n as i128) < 0;
                    plan.rules.push(Rule(
                        Term::Param(i),
                        NOTHING,
                        Op::Eq,
                        Term::Literal(Number(-i8::from(negative), n)),
                    ));
                }
                let value = value.or_else(|| edge.map(|e| boundary(e, i, kind.bounds().hi.1)));
                proposals[i].push(value.and_then(|n| proposal(kind, n)));
            }
        }
        for values in &mut proposals {
            values.reverse();
        }
        source.proposals = proposals;
    }

    /// Only offsets are temporary. The actual selected values are written
    /// into the normal argument choices, for deduplication and replay.
    pub fn prepare(
        &self,
        source: &mut Source,
        attempt: usize,
        ordinary: bool,
        seed: u64,
        deck: &mut Deck,
    ) -> Option<Vec<u64>> {
        let start = self.edges.max(1);
        if attempt >= start && attempt < self.probes() {
            self.probe(source, attempt - start);
            return None;
        }
        if self.edges == 0 || (attempt >= self.edges && ordinary) {
            return None;
        }
        let mut offsets = Source::random(seed, Hints::default());
        let edge = (attempt < self.edges).then_some(attempt);
        self.apply(source, edge, |max| {
            offsets.draw(max, |s, rng| {
                let preferred = edge.map(|e| boundary(e, s.position(), max.into()) as u64);
                if s.position() == 0 {
                    deck.pick(max, preferred, |n| rng.up_to(n))
                } else {
                    preferred.unwrap_or_else(|| rng.up_to(max))
                }
            })
        });
        Some(offsets.choices())
    }

    /// Simplify the independent choices first. For example, lowering one
    /// part of a fixed sum raises the other. The final candidate still has
    /// to fail under its original precondition and schedule.
    pub fn shrink(
        &self,
        target: Target,
        original: &[u64],
        offsets: Vec<u64>,
        attempts: usize,
        fails: impl Fn(&[u64]) -> bool,
    ) -> (Vec<u64>, bool) {
        let mut args = Source::replay(original.to_vec());
        drop((target.input)(&mut args));
        let order = &original[args.position().min(original.len())..];
        let mut best = original.to_vec();
        let (_, complete) = choices::shrink(offsets, usize::MAX, attempts, |simpler| {
            let mut source = Source::replay(original.to_vec());
            let mut offsets = Source::replay(simpler.to_vec());
            self.apply(&mut source, None, |max| offsets.number(max));
            drop((target.input)(&mut source));
            let mut candidate = source.choices();
            candidate.extend_from_slice(order);
            // The first argument may itself be the *dependent* part of a
            // sum and become larger. It is the offset tape that shrinks.
            if candidate != best && candidate.len() <= best.len() && fails(&candidate) {
                best = candidate;
                true
            } else {
                false
            }
        });
        (best, complete)
    }
}
