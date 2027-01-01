//! Real Tokio and simulated hosts retry an input. Only sim records choices.
use super::{
    Cases, Context, DeserializeOwned, Error, Serialize, Status, Value, json,
    replay::{self, Failure},
    result,
};
use crate::testing::{
    cases::{Execution, Interruption},
    sim::Runtime,
    turmoil::World,
};
use std::{
    future::Future,
    panic::{AssertUnwindSafe, catch_unwind},
    rc::Rc,
};

#[doc(hidden)]
pub trait Property {
    fn check(self) -> Result<(), String>;
}

impl Property for () {
    fn check(self) -> Result<(), String> {
        Ok(())
    }
}

impl Property for Result<(), String> {
    fn check(self) -> Result<(), String> {
        self
    }
}

// Rust 2024 can infer `!` for an async block that always panics. On
// Rust 1.89 we can name this type through a function's return type.
#[doc(hidden)]
pub trait ReturnType {
    type Output;
}

impl<T> ReturnType for fn() -> T {
    type Output = T;
}

impl Property for <fn() -> ! as ReturnType>::Output {
    fn check(self) -> Result<(), String> {
        self
    }
}

#[doc(hidden)]
pub fn sim<C, F>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    property: impl Fn(C) -> F + 'static,
) -> Result<Value, Error>
where
    C: Clone + Eq + Serialize + DeserializeOwned + 'static,
    F: Future<Output: Property> + 'static,
{
    let property = Rc::new(property);
    // Replays restore the effective seed (including CLI overrides) without
    // another draw. Also check that the scenario's seed policy did not change.
    let declared_seed = cases.declared_seed();
    let regression = ctx.replay.as_ref().is_some_and(|r| r.corpus.is_some());
    let mut event = super::model::check(
        ctx,
        cases,
        |input| {
            let property = Rc::clone(&property);
            let input = input.clone();
            Runtime::new(async move { property(input).await.check() })
        },
        |runtime| (declared_seed, runtime.state()),
        |(_, state)| {
            // Only a successful root returns through finish(). Permit that
            // one new terminal marker in the last step of a completed replay.
            let root = crate::testing::sim::Event::Completed(Default::default());
            let Some(index) = state.events.iter().position(|event| *event == root) else {
                return false;
            };
            state.events.remove(index);
            true
        },
    )?;
    if regression {
        return Ok(event);
    }
    event["schedule_controlled"] = json!(true);
    event["replay_mode"] = json!("controlled_path");
    event["replay_outcome"] = json!(ctx.replay.as_ref().map(|_| "same_failure"));
    Ok(event)
}

#[doc(hidden)]
pub fn tokio<C, F>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    property: impl Fn(C) -> F,
) -> Result<Value, Error>
where
    C: Clone + Eq + Serialize + DeserializeOwned,
    F: Future<Output: Property>,
{
    run_inputs(ctx, cases, |input, _, _| {
        let runtime = ::tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .map_err(|_| "cannot start Tokio runtime")?;
        // A constructor may create a timer or call spawn before returning.
        Ok(
            match runtime.block_on(async { property(input).await.check() }) {
                Ok(()) => Attempt::Done,
                Err(reason) => Attempt::Failed(reason),
            },
        )
    })
}

#[doc(hidden)]
pub fn turmoil<C>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    setup: impl Fn(&mut World, C),
) -> Result<Value, Error>
where
    C: Clone + Eq + Serialize + DeserializeOwned,
{
    run_inputs(ctx, cases, |input, seed, ticks| {
        let mut world = World::new(seed);
        setup(&mut world, input);
        Ok(match world.drive(ticks) {
            Ok(None) => Attempt::Done,
            Ok(Some(stop)) => Attempt::Interrupted(stop),
            Err(reason) => Attempt::Failed(reason.to_string()),
        })
    })
}

enum Attempt {
    Done,
    Interrupted(Interruption),
    Failed(String),
}

fn run_inputs<C>(
    ctx: &Context<'_>,
    cases: Cases<'_, C>,
    run: impl Fn(C, u64, usize) -> Result<Attempt, String>,
) -> Result<Value, Error>
where
    C: Clone + Eq + Serialize + DeserializeOwned,
{
    if let Some(saved) = &ctx.replay
        && (saved.schedule_seed != 0 || saved.path_seed.is_some() || !saved.choices.is_empty())
    {
        return Err(replay::changed());
    }
    let batch = ctx.prepare(cases.input_only())?;
    let report = batch.run(|plan| {
        // Use the root seed. Retrying one input drops its original index.
        let outcome = catch_unwind(AssertUnwindSafe(|| {
            run(plan.input.clone(), batch.seed, plan.limits.steps)
        }));
        let (failure, interruption) = match outcome {
            Ok(Err(error)) => return Err(error),
            Ok(Ok(Attempt::Done)) => (None, None),
            Ok(Ok(Attempt::Interrupted(stop))) => (None, Some(stop)),
            Ok(Ok(Attempt::Failed(reason))) => (Some(format!("error: {reason}")), None),
            Err(payload) => {
                let message = payload
                    .downcast_ref::<String>()
                    .map(String::as_str)
                    .or_else(|| payload.downcast_ref::<&str>().copied())
                    .unwrap_or("non-text panic payload");
                (Some(format!("panic: {message}")), None)
            }
        };
        Ok(Execution {
            paths: 1,
            samples: usize::from(interruption.is_none()),
            steps: 0,
            exhaustive: false,
            interrupted: interruption.is_some(),
            interruption,
            failures: usize::from(failure.is_some()),
            first_failure: failure.map(|reason| (plan.input.clone(), reason)),
        })
    });
    if let Some(expected) = ctx.replay.as_ref().and_then(|r| r.corpus.as_ref()) {
        if report.inputs != 1
            || report.paths != 1
            || report.attempts != 1
            || report.interrupted
            || report.exhausted
            || report.error.is_some()
        {
            return Err(Error::Evidence("incomplete input retry".into()));
        }
        return match (report.status, report.first_failure) {
            (Status::Sampled, None) => Ok(expected.input_only(None)),
            (Status::Failed, Some((_, reason))) => Ok(expected.input_only(Some(&reason))),
            _ => Err(replay::changed()),
        };
    }
    let failure = report
        .first_failure
        .as_ref()
        .map(|(input, reason)| Failure::input_only(reason).record(ctx, input, batch.seed))
        .transpose()?;
    let mut event = result(&report, failure, None);
    // The batch counts executions as samples for input budgeting. The
    // public path and step counts refer only to controlled schedules.
    event["paths"] = json!(0);
    event["samples"] = json!(0);
    if report.status == Status::Sampled {
        event["status"] = json!(if ctx.replay.is_some() {
            "not_reproduced"
        } else {
            "sampled"
        });
    }
    event["schedule_controlled"] = json!(false);
    event["replay_mode"] = json!("input_only");
    event["replay_outcome"] = match (ctx.replay.is_some(), report.status) {
        (true, Status::Sampled) => json!("passed"),
        (true, Status::Failed) if event["failure"]["reproduced"] == true => json!("same_failure"),
        (true, Status::Failed) => json!("different_failure"),
        _ => Value::Null,
    };
    Ok(event)
}
