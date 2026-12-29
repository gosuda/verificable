//! Candidate proposals for one target. They only affect exploration and
//! related shrink attempts. Exhaustive enumeration, the actual check and
//! every replay consume ordinary v1 choices.
use super::{
    choices::{self, Deck, Hints, Proposal, Rng, Source},
    generation::{Kind, NOTHING, Number, Op, Plan, Rule, Term, ZERO, probes},
    rt::Target,
};

pub struct Guide {
    plan: Plan,
    shared: &'static [usize],
    calls: usize,
    /// Constructed boundary cases before the independent probes. Zero
    /// means the condition can only be used as a filter.
    edges: usize,
    examples: Vec<Vec<u64>>,
}

/// Keep ordinary literal hints useful inside narrow ranges. Try each
/// offset once, including its reflection for the other part of a sum.
/// These are proposals only. An excluded value or another constraint can
/// shift the selected argument.
fn examples(plan: &Plan, hints: Hints) -> Vec<Vec<u64>> {
    let mut first = None;
    plan.choose(|i, width| {
        first.get_or_insert((i, width));
        0
    });
    let (Some((i, width)), Some(bounds)) = (first, plan.bounds()) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    let mut add = |offset: u128| {
        // Both ends and their immediate neighbours already ran.
        if offset > 1 && offset < width.saturating_sub(1) && rows.len() < 32 {
            let mut row = Vec::new();
            if width > u128::from(u64::MAX) {
                row.push((offset >> 64) as u64);
            }
            row.push(offset as u64);
            if !rows.contains(&row) {
                rows.push(row);
            }
        }
    };
    add(width / 2);
    for &hint in hints.numbers.iter().take(64) {
        let number = Number(0, hint.into());
        for value in [number, ZERO.minus(number)] {
            let Number(high, offset) = value.minus(bounds[i].lo);
            if high == 0 && offset <= width {
                add(offset);
                add(width - offset);
            }
        }
    }
    rows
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

impl Guide {
    pub fn new(target: &Target, scheduled: bool, hints: Hints) -> Option<Self> {
        let plan = target.generation?();
        let edges = plan.edges();
        Some(Self {
            examples: if edges == 0 {
                Vec::new()
            } else {
                examples(&plan, hints)
            },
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
        probes(self.plan.kinds.len()) + self.edges.max(1)
    }

    /// Ordinary probes do not impose any inferred relationship. In
    /// particular they can still panic while evaluating the precondition.
    fn probe(&self, source: &mut Source, edge: usize) {
        for (i, kind) in self.plan.kinds.iter().copied().enumerate() {
            let value = kind.independent(edge, i).and_then(|n| proposal(kind, n));
            source.proposals.push(vec![value; self.calls]);
        }
    }

    /// Draw unrelated arguments and vector elements as before. Several
    /// overlapping calls get their own values but see the same shared slice.
    fn apply(
        &self,
        source: &mut Source,
        edge: Option<usize>,
        mut pick: impl FnMut(u64, Option<u64>) -> u64,
    ) -> bool {
        let mut guided = false;
        let mut plan = self.plan.clone();
        let mut proposals = vec![Vec::with_capacity(self.calls); plan.kinds.len()];
        for call in 0..self.calls {
            let values = plan.draw_with(edge, &mut pick);
            for (i, value) in values.into_iter().enumerate() {
                let kind = plan.kinds[i];
                guided |= value.is_some();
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
                proposals[i].push(value.and_then(|n| proposal(kind, n)));
            }
        }
        for values in &mut proposals {
            values.reverse();
        }
        source.proposals = proposals;
        guided
    }

    /// Only offsets are temporary. The actual selected values are written
    /// into the normal argument choices, for deduplication and replay.
    pub fn prepare(
        &self,
        source: &mut Source,
        attempt: usize,
        ordinary: bool,
        offset_seeds: &mut Rng,
        deck: &mut Deck,
    ) -> Option<Vec<u64>> {
        let start = self.edges.max(1);
        if attempt >= start && attempt < self.probes() {
            self.probe(source, attempt - start);
            return None;
        }
        let example = attempt
            .checked_sub(self.probes())
            .and_then(|i| self.examples.get(i));
        if self.edges == 0 || (attempt >= self.edges && ordinary && example.is_none()) {
            return None;
        }
        let mut offsets = Source::random(offset_seeds.next(), Hints::default());
        let edge = (attempt < self.edges).then_some(attempt);
        let guided = self.apply(source, edge, |max, preferred| {
            offsets.draw(max, |s, rng| {
                let preferred = preferred.or_else(|| example?.get(s.position()).copied());
                if s.position() == 0 {
                    deck.pick(max, preferred, |n| rng.up_to(n))
                } else {
                    preferred.unwrap_or_else(|| rng.up_to(max))
                }
            })
        });
        guided.then(|| offsets.choices())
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
            self.apply(&mut source, None, |max, _| offsets.number(max));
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
