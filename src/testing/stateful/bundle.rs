use super::Generator;
use std::collections::BTreeMap;

/// A command can only read a live output. Taking it reserves its ID forever.
#[derive(Clone, Copy, Debug, Eq, PartialEq, thiserror::Error)]
pub enum ValueError {
    #[error("no value from command {0}")]
    Missing(usize),
    #[error("the value from command {0} was already consumed")]
    Consumed(usize),
    #[error("command {0} already produced a value in this bundle")]
    Duplicate(usize),
}

/// One output per producing command, addressed by its stable step ID.
/// Store the business key or the actual result in the value. Use separate
/// bundles for different kinds of output. Shrinking never renumbers a step.
///
/// ```
/// use verificable::testing::stateful::{Bundle, ValueError};
///
/// let mut tickets = Bundle::default();
/// tickets.insert(7, "ticket-42")?;
/// assert_eq!(tickets.get(7), Ok(&"ticket-42"));
/// assert_eq!(tickets.take(7), Ok("ticket-42"));
/// assert_eq!(tickets.get(7), Err(ValueError::Consumed(7)));
/// assert_eq!(tickets.get(8), Err(ValueError::Missing(8)));
/// assert_eq!(tickets.insert(7, "new ticket"), Err(ValueError::Duplicate(7)));
/// # Ok::<_, ValueError>(())
/// ```
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Bundle<T> {
    values: BTreeMap<usize, Option<T>>,
    live: usize,
}

impl<T> Default for Bundle<T> {
    fn default() -> Self {
        Self {
            values: BTreeMap::new(),
            live: 0,
        }
    }
}

impl<T> Bundle<T> {
    /// Store a result without replacing any earlier value or consumption record.
    pub fn insert(&mut self, id: usize, value: T) -> Result<(), ValueError> {
        let std::collections::btree_map::Entry::Vacant(slot) = self.values.entry(id) else {
            return Err(ValueError::Duplicate(id));
        };
        slot.insert(Some(value));
        self.live += 1;
        Ok(())
    }

    /// Borrow a result without consuming it.
    pub fn get(&self, id: usize) -> Result<&T, ValueError> {
        self.values
            .get(&id)
            .ok_or(ValueError::Missing(id))?
            .as_ref()
            .ok_or(ValueError::Consumed(id))
    }

    /// Consume a result once. Its ID will no longer be drawn.
    pub fn take(&mut self, id: usize) -> Result<T, ValueError> {
        let value = self
            .values
            .get_mut(&id)
            .ok_or(ValueError::Missing(id))?
            .take()
            .ok_or(ValueError::Consumed(id))?;
        self.live -= 1;
        Ok(value)
    }

    /// Number of live results.
    pub fn len(&self) -> usize {
        self.live
    }

    pub fn is_empty(&self) -> bool {
        self.live == 0
    }

    /// Live IDs and results in increasing producer ID order.
    pub fn iter(&self) -> impl Iterator<Item = (usize, &T)> {
        self.values
            .iter()
            .filter_map(|(&id, slot)| Some((id, slot.as_ref()?)))
    }

    /// Draw a live producer ID in stable order, or return `None` for no live values.
    pub fn draw(&self, g: &mut Generator) -> Option<usize> {
        let rank = g.number(self.live.checked_sub(1)? as u64) as usize;
        self.iter().nth(rank).map(|(id, _)| id)
    }
}
