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
        let Outcome::Failed(kind) = run.outcome else {
            return Err(replay::changed());
        };
        if run.trace.len() != ranks.len() {
            return Err(replay::changed());
        }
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

    let report = batch.check(ctx.name, start, observe);
    let failure = report
        .first_failure
        .as_ref()
        .map(|bad| {
            let ranks: Vec<_> = bad
                .trace()
                .iter()
                .map(|d| {
                    d.runnable
                        .binary_search(&d.chosen)
                        .expect("recorded choice") as u64
                })
                .collect();
            Failure::new(
                bad.schedule_seed(),
                bad.path_seed(),
                choices::encode(&ranks),
                format_args!("{:?}", bad.trace()),
                format_args!("{:?}", bad.states()),
                format_args!("{:?}", bad.kind()),
            )
            .record(ctx, bad.input(), report.seed)
        })
        .transpose()?;
    Ok(result(&report, failure))
}
