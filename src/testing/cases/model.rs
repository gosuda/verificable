use super::{
    Batch, Cases, Execution, Failure, Generator, Report, Sampling, Status, recording::Observed,
};
use crate::testing::{
    harness::choices,
    schedule::{self, Decision, Model, Outcome},
};

/// The concrete recording for a model with input `C` and observation `S`.
pub type ModelFailure<C, M, S> = Failure<C, <M as Model>::Id, <M as Model>::Failure, S>;

impl<C: Clone + Eq> Cases<'_, C> {
    /// Prepare once and [check](Batch::check) each input's schedules.
    pub fn check<M: Model, S: Clone + Eq>(
        self,
        model: &str,
        start: impl Fn(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) -> Report<ModelFailure<C, M, S>>
    where
        M::Failure: Eq,
    {
        self.prepare().check(model, start, observe)
    }

    /// As [`Self::check`], also counting actual seeded paths across inputs.
    pub fn check_with_sampling<M: Model, S: Clone + Eq>(
        self,
        model: &str,
        start: impl Fn(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) -> (Report<ModelFailure<C, M, S>>, Sampling)
    where
        M::Failure: Eq,
    {
        self.prepare().check_with_sampling(model, start, observe)
    }
}

impl<C: Clone + Eq> Batch<'_, C> {
    /// Start a fresh deterministic model from the same input for each
    /// path. Use a stable model identity that changes with the code and
    /// rules. Return a stable failure kind from `Model::step` or `prepare`.
    /// Include any input-dependent details in the observation instead.
    pub fn check<M: Model, S: Clone + Eq>(
        &self,
        model: &str,
        start: impl Fn(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) -> Report<ModelFailure<C, M, S>>
    where
        M::Failure: Eq,
    {
        self.check_with_sampling(model, start, observe).0
    }

    /// As [`Self::check`], with the actual seeded starts and finished samples
    /// in the search. Unused plans and simplification attempts add nothing.
    pub fn check_with_sampling<M: Model, S: Clone + Eq>(
        &self,
        model: &str,
        start: impl Fn(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) -> (Report<ModelFailure<C, M, S>>, Sampling)
    where
        M::Failure: Eq,
    {
        let mut sampling = Sampling::default();
        let mut report = self.run(|plan| {
            if model.is_empty() {
                return Err("missing model identity".into());
            }
            let mut steps = 0;
            let mut states = None;
            let search = schedule::explore_bounded(
                plan.seed,
                plan.limits,
                || Observed::new(start(plan.input), &observe),
                |m, path| {
                    sampling.observe(path);
                    steps += path.trace.len();
                    if states.is_none() && matches!(path.outcome, Outcome::Failed(_)) {
                        states = Some(m.states.clone());
                    }
                },
            );
            Ok(Execution::from_search(search, steps, |path| {
                let Outcome::Failed(kind) = path.outcome else {
                    unreachable!()
                };
                Failure {
                    model: model.to_owned(),
                    input: plan.input.clone(),
                    seed: self.seed,
                    schedule_seed: plan.seed,
                    path_seed: path.seed,
                    shrunk: false,
                    trace: path.trace,
                    states: states.expect("visited the first failure"),
                    kind,
                }
            }))
        });
        if self.config.shrink > 0 && report.first_failure.is_some() {
            self.shrink(&mut report, start, observe);
        }
        (report, sampling)
    }

    fn shrink<M: Model, S>(
        &self,
        report: &mut Report<ModelFailure<C, M, S>>,
        start: impl Fn(&C) -> M,
        observe: impl Fn(&M) -> S,
    ) where
        M::Failure: Eq,
    {
        let first = report.first_failure.as_ref().expect("observed failure");
        let entry = &self.entries[report.inputs - 1];
        let mut input = entry.choices.clone().unwrap_or_default();
        let mut order = ranks(&first.trace);
        let work = &mut report.shrink;
        loop {
            let current = report.shrunk.as_ref().unwrap_or(first);
            let mut improved = None;
            for candidate in candidates(&input, &order) {
                if work.attempts == self.config.shrink
                    || report.paths + work.paths == self.config.max_paths
                    || report.steps + work.steps == self.config.max_steps
                {
                    work.limited = true;
                    return;
                }
                work.attempts += 1;
                let (value, choices, ranks_to_try) = match candidate {
                    Candidate::Input(words) => {
                        let mut generator = Generator::replay(&words);
                        let value = self.draw.as_ref().expect("generated choices")(&mut generator);
                        let choices = generator.choices();
                        if (choices.len(), &choices) >= (input.len(), &input)
                            || value == current.input
                        {
                            continue;
                        }
                        match self.conditions.admits(&value) {
                            Ok(true) => {}
                            Ok(false) => continue,
                            Err(message) => {
                                report.status = Status::Error;
                                report.error = Some(message);
                                return;
                            }
                        }
                        (value, Some(choices), &order)
                    }
                    Candidate::Order(ref ranks) => (current.input.clone(), None, ranks),
                };

                let remaining = self.config.max_steps - report.steps - work.steps;
                let limit = self.config.limits.steps.min(remaining);
                let mut fresh = Observed::new(start(&value), &observe);
                // Only simplification may fill new choices or adapt to a
                // changed ready set. Strict replay uses the new actual trace.
                let mut next = ranks_to_try.iter();
                let path = schedule::drive(&mut fresh, limit, &[], |ready| {
                    let rank = next.next().copied().unwrap_or(0) as usize;
                    Some(rank.min(ready.len() - 1))
                });
                work.paths += 1;
                work.steps += path.trace.len();
                let Outcome::Failed(kind) = path.outcome else {
                    continue;
                };
                if kind != first.kind {
                    continue;
                }
                let new_order = ranks(&path.trace);
                if choices.is_none()
                    && (path.trace.len(), &new_order) >= (current.trace.len(), &order)
                {
                    continue;
                }
                report.shrunk = Some(Failure {
                    model: first.model.clone(),
                    input: value,
                    seed: first.seed,
                    schedule_seed: first.schedule_seed,
                    path_seed: None,
                    shrunk: true,
                    trace: path.trace,
                    states: fresh.states,
                    kind,
                });
                improved = Some((choices, new_order));
                break;
            }
            let Some((choices, new_order)) = improved else {
                break;
            };
            if let Some(choices) = choices {
                input = choices;
            }
            order = new_order;
        }
    }
}

// A schedule is a sequence of indices into the sorted ready sets. Trailing
// zero indices are implicit during simplification, never during replay.
fn ranks<I: Ord>(trace: &[Decision<I>]) -> Vec<u64> {
    let mut words: Vec<_> = trace
        .iter()
        .map(|d| {
            d.runnable
                .binary_search(&d.chosen)
                .expect("chosen was ready") as u64
        })
        .collect();
    choices::trim(&mut words, 0);
    words
}

enum Candidate {
    Input(Vec<u64>),
    Order(Vec<u64>),
}

fn candidates<'a>(input: &'a [u64], order: &'a [u64]) -> impl Iterator<Item = Candidate> + 'a {
    let simple_order = (!order.is_empty()).then(|| Candidate::Order(Vec::new()));
    let small_input = input
        .iter()
        .any(|&x| x > 1)
        .then(|| Candidate::Input(input.iter().map(|&x| x.min(1)).collect()));
    simple_order
        .into_iter()
        .chain(small_input)
        .chain(choices::simpler(input).map(Candidate::Input))
        .chain(choices::simpler(order).map(Candidate::Order))
}
