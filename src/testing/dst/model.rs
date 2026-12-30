use super::{
    Cases, Context, DeserializeOwned, Error, Serialize, Value,
    replay::{self, Failure},
    reproduced, result,
};
use crate::testing::{
    cases::Observed,
    harness::choices,
    schedule::{self, Model, Outcome},
};
use std::fmt::Debug;

#[doc(hidden)]
pub fn model<C, M, S>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    start: impl Fn(&C) -> M,
    observe: impl Fn(&M) -> S,
) -> Result<Value, Error>
where
    C: Clone + Eq + Serialize + DeserializeOwned,
    M: Model,
    M::Id: Debug,
    M::Failure: Eq + Debug,
    S: Clone + Eq + Debug,
{
    check(ctx, cases, start, observe, |_| false)
}

pub(super) fn check<C, M, S>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    start: impl Fn(&C) -> M,
    observe: impl Fn(&M) -> S,
    completed: impl FnOnce(&mut S) -> bool,
) -> Result<Value, Error>
where
    C: Clone + Eq + Serialize + DeserializeOwned,
    M: Model,
    M::Id: Debug,
    M::Failure: Eq + Debug,
    S: Clone + Eq + Debug,
{
    let batch = ctx.prepare(cases)?;
    if let Some(record) = &ctx.replay {
        let plan = batch.plans().next().ok_or_else(replay::changed)?;
        let ranks = choices::decode(&record.choices).ok_or_else(replay::changed)?;
        if ranks.len() > plan.limits.steps {
            return Err(replay::changed());
        }
        let mut model = Observed::new(start(plan.input), &observe);
        let mut next = ranks.iter();
        let run = schedule::drive(&mut model, ranks.len(), &[], |ready| {
            usize::try_from(*next.next()?)
                .ok()
                .filter(|&rank| rank < ready.len())
        });
        if run.trace.len() != ranks.len() {
            return Err(replay::changed());
        }
        if let Some(expected) = &record.corpus {
            let reason = match run.outcome {
                Outcome::Complete if !run.trace.is_empty() => None,
                Outcome::Failed(ref kind) => Some(format!("{kind:?}")),
                _ => return Err(replay::changed()),
            };
            let compare = |states: &[S]| {
                expected.controlled(
                    format_args!("{:?}", run.trace),
                    format_args!("{states:?}"),
                    reason.as_deref(),
                )
            };
            let verdict = compare(&model.states);
            if verdict.is_err()
                && reason.is_none()
                && model.states.last_mut().is_some_and(completed)
            {
                return compare(&model.states);
            }
            return verdict;
        }
        let Outcome::Failed(kind) = run.outcome else {
            return Err(replay::changed());
        };
        let failure = Failure::new(
            record.schedule_seed,
            record.path_seed,
            record.choices.clone(),
            format_args!("{:?}", run.trace),
            format_args!("{:?}", model.states),
            format_args!("{kind:?}"),
        )
        .record(ctx, plan.input, batch.seed)?;
        return Ok(reproduced(&batch, ranks.len(), failure));
    }

    let (report, sampling) = batch.check_with_sampling(ctx.name, start, observe);
    let failure = report
        .first_failure
        .as_ref()
        .map(|bad| {
            Failure::model(
                bad.schedule_seed(),
                bad.path_seed(),
                bad.trace(),
                format_args!("{:?}", bad.states()),
                format_args!("{:?}", bad.kind()),
            )
            .record(ctx, bad.input(), report.seed)
        })
        .transpose()?;
    Ok(result(&report, failure, Some(sampling)))
}
