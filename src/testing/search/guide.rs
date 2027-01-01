/// Maximize one score by changing one choice at a time. The caller owns
/// the budget, ordinary draws, preconditions and duplicate checks.
#[derive(Default)]
pub struct Guide {
    best: Option<(i128, Vec<u64>)>,
    high: Vec<u64>,
    next: usize,
    ordinary: bool,
}

impl Guide {
    /// Supply the actual argument choices, without a fixed prefix or
    /// schedule. Only admitted, passing inputs can guide the search.
    /// Keep the first best input on ties.
    pub fn observe(&mut self, choices: &[u64], score: i128, passed: bool) {
        if !passed || choices.is_empty() {
            return;
        }
        // Estimate a useful scale for each position. Bounds can depend on
        // earlier choices, so these are hints, never constraints.
        if self.high.len() < choices.len() {
            self.high.resize(choices.len(), 0);
        }
        for (high, &word) in self.high.iter_mut().zip(choices) {
            *high = (*high).max(word);
        }
        if self.best.as_ref().is_none_or(|(best, _)| score > *best) {
            self.best = Some((score, choices.to_vec()));
        }
    }

    /// Call once per attempt after any required probes. A proposal is
    /// always followed by an ordinary draw (`None`), even after a reject
    /// or duplicate. Let the original generator clamp proposed words
    /// and record what it actually used.
    pub fn propose(&mut self) -> Option<Vec<u64>> {
        if std::mem::take(&mut self.ordinary) {
            return None;
        }
        let (_, best) = self.best.as_ref()?;
        self.ordinary = true;
        let at = self.next % best.len();
        let sweep = self.next / best.len();
        self.next = self.next.wrapping_add(1);

        // Try both edges, then move either way in successively smaller
        // steps. The last pair of sweeps tries immediate neighbours.
        let value = best[at];
        let high = self.high[at].max(1);
        let levels = high.ilog2().max(1) as usize;
        let change = sweep % (2 + 2 * levels);
        let mut proposal = best.clone();
        proposal[at] = match change {
            0 => u64::from(value == 0),
            1 => u64::MAX - u64::from(value == u64::MAX),
            _ => {
                let step = (high >> (change / 2)).max(1);
                if value == 0 || (change.is_multiple_of(2) && value < u64::MAX) {
                    value.saturating_add(step)
                } else {
                    value.saturating_sub(step)
                }
            }
        };
        Some(proposal)
    }
}
