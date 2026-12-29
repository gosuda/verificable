use super::super::harness::choices::{Hints, Source};

/// Draws from the property tester. A generator must return and must use
/// only these draws for randomness so that shrinking can repeat it.
pub struct Generator {
    source: Source,
    edge: Option<usize>,
}

impl Generator {
    pub(super) fn new(attempt: usize, seed: u64) -> Self {
        Self {
            source: Source::random(seed, Hints::default()),
            edge: (attempt < 6).then_some(attempt),
        }
    }

    pub(super) fn replay(choices: &[u64]) -> Self {
        Self {
            source: Source::replay(choices.to_vec()),
            edge: None,
        }
    }

    pub(super) fn choices(&self) -> Vec<u64> {
        self.source.choices()
    }

    /// An integer in `0..=max`, even for zero or `u64::MAX`. Each draw
    /// may use a different bound computed from the preceding draws.
    pub fn number(&mut self, max: u64) -> u64 {
        let Some(edge) = self.edge else {
            return self.source.number(max);
        };
        self.source.draw(max, |s, _| match edge {
            0 => 0,
            1 => max,
            2 => 1.min(max),
            3 => max.saturating_sub(1),
            _ if (edge + s.position()).is_multiple_of(2) => 0,
            _ => max,
        })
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
}

macro_rules! unsigned {
    ($($t:ty),*) => {$(
        impl Arbitrary for $t {
            fn generate(g: &mut Generator) -> Self {
                g.number(<$t>::MAX as u64) as $t
            }

            const SIZE: Option<usize> = 1usize.checked_shl(<$t>::BITS);
        }
    )*};
}

unsigned!(u8, u16, u32, u64, usize);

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
