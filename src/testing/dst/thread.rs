use super::{
    Cases, Context, DeserializeOwned, Edition, Error, Serialize, Value,
    replay::{self, Failure},
    reproduced, result,
};
use crate::testing::{
    cases::{Execution, Interruption, Sampling},
    schedule::Outcome,
    threads::{self, Input, Plan},
};

fn violation(
    input: &Input,
    path: &threads::Execution,
    check: &impl Fn(&Input, &threads::Execution) -> Result<(), String>,
) -> Option<String> {
    match &path.run.outcome {
        Outcome::Complete => check(input, path).err(),
        Outcome::Failed(()) => Some("thread worker panicked".into()),
        _ => None,
    }
}

fn failure(
    input: &Input,
    path: &threads::Execution,
    schedule_seed: u64,
    reason: String,
) -> Failure {
    Failure::new(
        schedule_seed,
        path.run.seed,
        threads::encode_trace(&path.run.trace),
        format_args!("{:?}", path.run.trace),
        format_args!("{input:?} {:?} {:?}", path.states, path.run.outcome),
        format_args!("{reason}"),
    )
}

#[doc(hidden)]
pub fn threads<C: Eq + Serialize + DeserializeOwned>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    source: &str,
    map: impl Fn(&C) -> Input,
    check: impl Fn(&Input, &threads::Execution) -> Result<(), String>,
) -> Result<Value, Error> {
    let batch = ctx.prepare(cases)?;
    let edition = match ctx.edition {
        Some(edition) => edition,
        None => Edition::of_package(ctx.root)?,
    };
    let mut program = threads::compile_edition(source, edition)?;
    if let Some(record) = &ctx.replay {
        let plan = batch.plans().next().ok_or_else(replay::changed)?;
        let input = map(plan.input);
        let trace = threads::decode_trace(&record.choices).ok_or_else(replay::changed)?;
        if trace.len() > plan.limits.steps {
            return Err(replay::changed());
        }
        let mut path = program.replay_input(&input, &trace)?;
        path.run.seed = record.path_seed;
        if let Some(expected) = &record.corpus {
            // A worker can panic during setup, before its first shared
            // operation. Completing without a decision cannot establish a pass.
            let finished = match path.run.outcome {
                Outcome::Failed(()) => true,
                Outcome::Complete => !trace.is_empty(),
                _ => false,
            };
            if !finished || path.run.trace != trace {
                return Err(replay::changed());
            }
            let reason = violation(&input, &path, &check);
            return expected.controlled(
                format_args!("{:?}", path.run.trace),
                format_args!("{input:?} {:?} {:?}", path.states, path.run.outcome),
                reason.as_deref(),
            );
        }
        let reason = violation(&input, &path, &check).ok_or_else(replay::changed)?;
        let bad = failure(&input, &path, record.schedule_seed, reason)
            .record(ctx, plan.input, batch.seed)?;
        return Ok(reproduced(&batch, trace.len(), bad));
    }
    let plans: Vec<_> = batch
        .plans()
        .map(|p| Plan {
            input: map(p.input),
            seed: p.seed,
            limits: p.limits,
        })
        .collect();
    let searches = program.explore_batch(&plans)?;
    let mut searches = searches.iter();
    let mut sampling = Sampling::default();
    let mut report = batch.run(|plan| {
        let search = searches.next().ok_or("missing thread exploration")?;
        let input = &search.plan.input;
        let mut run = Execution {
            paths: search.executions.len(),
            samples: search.samples,
            steps: 0,
            exhaustive: search.exhaustive(),
            interrupted: false,
            interruption: None,
            failures: 0,
            first_failure: None,
        };
        for path in &search.executions {
            sampling.observe(&path.run);
            run.steps += path.run.trace.len();
            let stopped = match &path.run.outcome {
                Outcome::StepLimit => Some(Interruption::StepLimit),
                Outcome::Blocked => Some(Interruption::Blocked),
                Outcome::Diverged(why) => Some(Interruption::Diverged(why.clone())),
                _ => None,
            };
            if stopped.is_some() {
                run.interrupted = true;
                run.interruption = stopped;
            } else if let Some(reason) = violation(input, path, &check) {
                run.failures += 1;
                if run.first_failure.is_none() {
                    run.first_failure = Some((plan.input, input, path, plan.seed, reason));
                }
            }
        }
        if run.interrupted != search.interrupted().is_some() {
            return Err("inconsistent thread interruption".into());
        }
        Ok(run)
    });
    // The first violation is already counted, even when no replay command fits.
    let bad = report
        .first_failure
        .take()
        .map(|(case, input, path, seed, reason)| {
            failure(input, path, seed, reason).record(ctx, case, report.seed)
        })
        .transpose()?;
    Ok(result(&report, bad, Some(sampling)))
}
