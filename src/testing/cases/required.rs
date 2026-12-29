use super::{Arbitrary, Batch, Cases, Generation, Generator, Inputs};
use crate::testing::generation::{self, Kind};
use crate::testing::harness::choices::Deck;
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};

/// Generate inputs using a Rust precondition and check that same expression
/// on the actual values. One parameter produces one value. Multiple parameters
/// produce a tuple. A slice parameter borrows a vector owned by the batch.
///
/// If only a prefix is supported the remainder still filters the candidates.
/// An unsupported condition uses ordinary generation followed by filtering.
/// The expression must be deterministic and free of side effects.
///
/// ```
/// use verificable::testing::cases::{Generation, requires};
///
/// let indexed = requires!(|xs: &[u8], i: usize| !xs.is_empty() && i < xs.len())
///     .prepare();
/// assert_eq!(indexed.generation, Some(Generation::Direct));
/// assert_eq!(indexed.inputs().len(), 32);
/// assert!(indexed.inputs().all(|(xs, i)| xs.get(*i).is_some()));
///
/// let limit = 20u64;
/// let filtered = requires!(|x: u64| x > 0 && x.count_ones() < limit as u32)
///     .prepare();
/// assert_eq!(filtered.generation, Some(Generation::Partial));
/// assert!(filtered.inputs().all(|&x| x > 0 && x.count_ones() < limit as u32));
/// ```
#[macro_export]
macro_rules! requires {
    (@pattern $name:ident) => { $name };
    (@pattern $($name:ident),+) => { ($($name),+) };
    (|$($name:ident : $ty:ty),+ $(,)?| $condition:expr $(,)?) => {{
        $crate::testing::cases::__guided(
            ::core::stringify!($condition),
            &[$((::core::stringify!($name),
                  <$ty as $crate::testing::cases::__Argument>::kind())),+],
            |g, mut planned| ($(
                <$ty as $crate::testing::cases::__Argument>::draw(g, planned.next().flatten())
            ),+),
            |input| {
                let $crate::requires!(@pattern $($name),+) = input;
                $(
                    let $name: $ty = <$ty as $crate::testing::cases::__Argument>::read($name);
                    let _ = &$name;
                )+
                $condition
            },
        )
    }};
}

// Keep the macro independent of the caller's crate name and imports. It
// needs to turn each declared type into an owned, replayable input.
pub trait Argument<'a>: Sized {
    type Owned: Arbitrary;
    fn read(input: &'a Self::Owned) -> Self;

    fn kind() -> Kind {
        Self::Owned::KIND
    }

    fn draw(g: &mut Generator, value: Option<u128>) -> Self::Owned {
        Self::Owned::planned(g, value)
    }
}

impl<'a, T: Arbitrary + Clone> Argument<'a> for T {
    type Owned = T;
    fn read(input: &'a T) -> Self {
        input.clone()
    }
}

impl<'a, T: Arbitrary> Argument<'a> for &'a [T] {
    type Owned = Vec<T>;
    fn read(input: &'a Self::Owned) -> Self {
        input
    }
}

type Predicate<'a, C> = Box<dyn Fn(&C) -> bool + 'a>;
type Build<C> = fn(&mut Generator, std::vec::IntoIter<Option<u128>>) -> C;

struct Relation<'a, C> {
    mode: Generation,
    test: Predicate<'a, C>,
    build: Build<C>,
    minima: Vec<(usize, u128)>,
}

pub(super) struct Conditions<'a, C> {
    relation: Option<Relation<'a, C>>,
    pub filter: Option<Predicate<'a, C>>,
}

impl<C> Conditions<'_, C> {
    pub fn new() -> Self {
        Self {
            relation: None,
            filter: None,
        }
    }

    pub fn generation(&self) -> Option<Generation> {
        use Generation::*;
        match (self.relation.as_ref().map(|r| r.mode), &self.filter) {
            (mode, None) => mode,
            (None | Some(Filter), Some(_)) => Some(Filter),
            _ => Some(Partial),
        }
    }

    pub fn admits(&self, input: &C) -> Result<bool, String> {
        evaluate(|| {
            self.relation.as_ref().is_none_or(|r| (r.test)(input))
                && self.filter.as_ref().is_none_or(|f| f(input))
        })
    }
}

fn evaluate(check: impl FnOnce() -> bool) -> Result<bool, String> {
    catch_unwind(AssertUnwindSafe(check)).map_err(|error| {
        let message = error
            .downcast_ref::<&str>()
            .copied()
            .or_else(|| error.downcast_ref::<String>().map(String::as_str))
            .unwrap_or("unknown panic");
        format!("precondition panicked: {message}")
    })
}

impl<C> Batch<'_, C> {
    // A constraint such as x+y == n must not hide overflow at the raw
    // boundaries. These checks never count as model executions or admissions.
    pub(super) fn probe(&mut self, draw: &dyn Fn(&mut Generator) -> C) {
        let Some(relation) = &self.conditions.relation else {
            return;
        };
        let raw = (0..6)
            .map(|edge| (relation.build)(&mut Generator::new(edge, 0), Vec::new().into_iter()));
        // Alternating zero and MAX misses operands two positions apart.
        // It also misses MIN for signed arguments, where even a <= b
        // does not prevent b - a from overflowing.
        let mixed = relation.minima.iter().map(|&(i, minimum)| {
            let mut values = vec![None; i + 1];
            values[i] = Some(minimum);
            (relation.build)(&mut Generator::new(1, 0), values.into_iter())
        });
        // The suffix can panic only inside the inferred interval. Probe
        // both ends even when the caller requests just one admissible case.
        let guided = if self.generation == Some(Generation::Partial) {
            2
        } else {
            0
        };
        let endpoints = (0..guided).map(|edge| draw(&mut Generator::new(edge, 0)));
        for input in raw.chain(mixed).chain(endpoints) {
            self.probes += 1;
            if let Err(message) = self.conditions.admits(&input) {
                self.error = Some(format!("boundary probe {}: {message}", self.probes));
                break;
            }
        }
    }
}

pub fn guided<'a, C: Arbitrary + 'a>(
    condition: &str,
    params: &[(&str, Kind)],
    build: Build<C>,
    test: impl Fn(&C) -> bool + 'a,
) -> Cases<'a, C> {
    let plan = syn::parse_str(condition)
        .ok()
        .map(|expr| generation::analyze(&expr, params));
    let mode = plan
        .as_ref()
        .map_or(Generation::Filter, generation::Plan::generation);
    let mut cases = Cases::any::<C>();
    if let Some(plan) = plan.filter(|_| mode != Generation::Filter) {
        let state = RefCell::new((Deck::default(), false));
        let draw = move |g: &mut Generator| {
            let (deck, mixed) = &mut *state.borrow_mut();
            let values = plan.draw(|max| g.offset(max, deck, *mixed));
            let input = build(g, values.into_iter());
            // Crossing the high and low boundaries adds no coverage if
            // all arguments depend on the same one choice.
            *mixed |= g.multiple_draws();
            input
        };
        cases.inputs = Inputs::Generated(Box::new(draw), C::SIZE);
    }
    cases.conditions.relation = Some(Relation {
        mode,
        test: Box::new(test),
        build,
        minima: params
            .iter()
            .enumerate()
            .filter_map(|(i, &(_, kind))| {
                let probe = match kind {
                    Kind::Other => false,
                    Kind::Signed(_) => params.len() > 1,
                    Kind::Unsigned(_) | Kind::Length => params.len() > 2,
                };
                probe.then(|| (i, kind.bounds().lo.1))
            })
            .collect(),
    });
    cases
}
