use super::super::{
    generation::Kind,
    harness::choices::{Deck, Hints, MAX_LENGTH, Source},
};

// Allow eight full vector arguments. Reserve the parent's elements before
// generating children so nested vectors cannot grow exponentially.
const ELEMENTS: usize = 8 * MAX_LENGTH;

/// Draws from the property tester. A generator must return and must use
/// only these draws for randomness so that shrinking can repeat it.
pub struct Generator {
    source: Source,
    edge: Option<usize>,
    field: usize,
    elements_left: usize,
}

impl Generator {
    pub(super) fn new(attempt: usize, seed: u64) -> Self {
        Self {
            source: Source::random(seed, Hints::default()),
            edge: (attempt < 6).then_some(attempt),
            field: 0,
            elements_left: ELEMENTS,
        }
    }

    pub(super) fn replay(choices: &[u64]) -> Self {
        Self {
            source: Source::replay(choices.to_vec()),
            edge: None,
            field: 0,
            elements_left: ELEMENTS,
        }
    }

    pub(super) fn choices(&self) -> Vec<u64> {
        self.source.choices()
    }

    /// An integer in `0..=max`, even for zero or `u64::MAX`. Each draw
    /// may use a different bound computed from the preceding draws.
    pub fn number(&mut self, max: u64) -> u64 {
        self.integer(max.into(), false) as u64
    }

    // Use the shared deck only for the first independent offset. The
    // remaining intervals may depend on it. Record the actual offset so
    // replay and shrinking never draw from or change the deck.
    pub(super) fn offset(&mut self, max: u64, deck: &mut Deck, mixed: bool) -> u64 {
        let first = self.field == 0;
        if first && !mixed && matches!(self.edge, Some(4 | 5)) {
            self.edge = None;
        }
        let edge = self.boundary(max.into(), false).map(|n| n as u64);
        self.source.draw(max, |_, rng| {
            if first {
                deck.pick(max, edge, |n| rng.up_to(n))
            } else {
                edge.unwrap_or_else(|| rng.up_to(max))
            }
        })
    }

    pub(super) fn multiple_draws(&self) -> bool {
        self.source.position() > 1
    }

    // A signed rank has its sign in bit zero. The maximum positive
    // value has rank max-1 and the minimum negative value has rank max.
    fn boundary(&mut self, max: u128, signed: bool) -> Option<u128> {
        let top = max - u128::from(signed);
        let edge = self.edge.map(|edge| match edge {
            0 => 0,
            1 => top,
            2 => (1 + u128::from(signed)).min(max),
            3 if signed => max,
            3 => max.saturating_sub(1),
            _ if (edge + self.field).is_multiple_of(2) => 0,
            _ => top,
        });
        self.field += 1;
        edge
    }

    fn integer(&mut self, max: u128, signed: bool) -> u128 {
        let edge = self.boundary(max, signed);
        let mut word = |shift: usize| {
            let limit = (max >> shift) as u64;
            match edge {
                Some(value) => self.source.draw(limit, |_, _| (value >> shift) as u64),
                None => self.source.number(limit),
            }
        };
        let high = if max > u128::from(u64::MAX) {
            word(64)
        } else {
            0
        };
        u128::from(high) << 64 | u128::from(word(0))
    }

    /// Compose several common inputs in a custom generator.
    pub fn any<C: Arbitrary>(&mut self) -> C {
        C::generate(self)
    }
}

/// An input for [`super::Cases::any`]. For dependent fields, a closure
/// passed to [`super::Cases::generate`] is often enough.
pub trait Arbitrary: Sized {
    fn generate(g: &mut Generator) -> Self;

    /// Known number of distinct values for small finite types, if available.
    const SIZE: Option<usize> = None;

    #[doc(hidden)]
    const KIND: Kind = Kind::Other;

    #[doc(hidden)]
    fn planned(g: &mut Generator, _: Option<u128>) -> Self {
        Self::generate(g)
    }
}

macro_rules! integers {
    ($kind:ident, $signed:literal, $($t:ty),*) => {$(
        impl Arbitrary for $t {
            fn generate(g: &mut Generator) -> Self {
                let max = u128::MAX >> (128 - <$t>::BITS);
                let rank = g.integer(max, $signed);
                if $signed {
                    let magnitude = (rank >> 1) as $t;
                    if rank & 1 == 0 { magnitude } else { !magnitude }
                } else {
                    rank as $t
                }
            }

            const SIZE: Option<usize> = 1usize.checked_shl(<$t>::BITS);
            const KIND: Kind = Kind::$kind(<$t>::BITS);

            fn planned(g: &mut Generator, value: Option<u128>) -> Self {
                value.map_or_else(|| Self::generate(g), |n| n as $t)
            }
        }
    )*};
}

integers!(Unsigned, false, u8, u16, u32, u64, u128, usize);
integers!(Signed, true, i8, i16, i32, i64, i128, isize);

impl<T: Arbitrary> Arbitrary for Vec<T> {
    fn generate(g: &mut Generator) -> Self {
        Self::planned(g, None)
    }

    const KIND: Kind = Kind::Length;

    fn planned(g: &mut Generator, value: Option<u128>) -> Self {
        let bound = g.elements_left.min(MAX_LENGTH);
        let n = value.map_or_else(
            || g.number(bound as u64) as usize,
            |n| (n as usize).min(bound),
        );
        g.elements_left -= n;
        (0..n).map(|_| g.any()).collect()
    }
}

impl Arbitrary for bool {
    fn generate(g: &mut Generator) -> Self {
        g.number(1) != 0
    }

    const SIZE: Option<usize> = Some(2);
}

macro_rules! tuple {
    ($($t:ident),+) => {
        impl<$($t: Arbitrary),+> Arbitrary for ($($t,)+) {
            fn generate(g: &mut Generator) -> Self {
                ($($t::generate(g),)+)
            }

            const SIZE: Option<usize> = {
                let mut size = Some(1usize);
                $(size = match (size, $t::SIZE) {
                    (Some(n), Some(m)) => n.checked_mul(m),
                    _ => None,
                };)+
                size
            };
        }
    };
}

tuple!(A);
tuple!(A, B);
tuple!(A, B, C);
tuple!(A, B, C, D);
tuple!(A, B, C, D, E);
tuple!(A, B, C, D, E, F);
tuple!(A, B, C, D, E, F, G);
tuple!(A, B, C, D, E, F, G, H);
