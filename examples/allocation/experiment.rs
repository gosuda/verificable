// Keep search, recording and replay separate. The first path in a depth
// first search need not be the shortest one that exposes a bug.
use super::{INPUT, Input, Mode, Observed, ResultOf, TIMEOUT, connections::SHORT, live, model};
use serde::Serialize;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use verificable::testing::{
    cases::{self, Cases, Config, Status},
    schedule::{self, Limits, Outcome},
    sim,
};

pub type Saved = cases::Failure<Input, sim::Step, sim::Failure, sim::State>;

impl Mode {
    fn violation(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Overwrite => Some(("allocation/overwrite/v1", "two grants without a release")),
            Self::OneRead => Some(("allocation/short/v1", SHORT)),
            _ => None,
        }
    }
}

#[derive(Default, Serialize)]
struct Counts {
    paths: usize,
    steps: usize,
    samples: usize,
    seeded_samples: usize,
    failures: usize,
    first_failure_path: Option<usize>,
    failure_lengths: BTreeMap<usize, usize>,
}

fn search(input: Input, mode: Mode, seed: u64, expected: Option<&Observed>) -> ResultOf<Counts> {
    let mut counts = Counts::default();
    let mut unexpected = None;
    let result = schedule::explore_bounded(
        seed,
        Limits::default(),
        || model(input, mode, expected.cloned()),
        |_, run| {
            counts.paths += 1;
            counts.steps += run.trace.len();
            if let Outcome::Failed(reason) = &run.outcome {
                let expected = mode
                    .violation()
                    .map(|(_, reason)| sim::Failure::Root(reason.into()));
                if Some(reason) != expected.as_ref() {
                    unexpected = Some(format!(
                        "unexpected failure on path {}: {reason:?}",
                        counts.paths
                    ));
                }
                counts.first_failure_path.get_or_insert(counts.paths);
                *counts.failure_lengths.entry(run.trace.len()).or_default() += 1;
            }
        },
    );
    if let Some(error) = unexpected {
        return Err(error.into());
    }
    if !result.exhaustive() || result.paths == 0 || result.paths != counts.paths {
        return Err(format!("incomplete {mode:?} search: {result:?}").into());
    }
    if mode.violation().is_some() && result.failures == 0 {
        return Err(format!("missed negative control {mode:?}").into());
    }
    counts.failures = result.failures;
    counts.samples = result.samples;
    counts.seeded_samples = result.seeded_samples();
    Ok(counts)
}

pub fn compare(seed: u64) -> ResultOf<Value> {
    let mut rows = Vec::new();
    for lose in [false, true] {
        let input = Input { lose, ..INPUT };
        let messages = live(input, Mode::Messages)?;
        let tcp = live(input, Mode::Streams)?;
        if messages != tcp {
            return Err("Tokio message and loopback TCP outcomes differ".into());
        }
        let mut streams = Vec::new();
        for (cuts, mode) in [
            (0, Mode::NoSplits),
            (1, Mode::Streams),
            (3, Mode::AllSplits),
        ] {
            let counts = search(input, mode, seed, Some(&tcp))?;
            streams.push(json!({"cuts_per_operation": cuts, "counts": counts}));
        }
        rows.push(json!({
            "input": input,
            "tokio_and_sim": {
                "replies": messages.replies.iter().map(|reply| format!("{reply:?}")).collect::<Vec<_>>(),
                "versions": messages.versions, "owners": messages.owners,
                "attempts": messages.attempts, "conflicts": messages.conflicts, "lost": messages.lost,
            },
            "messages": search(input, Mode::Messages, seed, Some(&messages))?,
            "streams": streams,
        }));
    }
    let limits = Limits::default();
    Ok(json!({
        "seed": seed, "timeout_ms": TIMEOUT.as_millis(), "exhaustive": true,
        "limits": {"paths": limits.paths, "samples": limits.samples, "steps": limits.steps},
        "comparisons": rows,
        "negative_controls": {
            "input": INPUT,
            "overwrite": search(INPUT, Mode::Overwrite, seed, None)?,
            "short": search(INPUT, Mode::OneRead, seed, None)?,
        },
    }))
}

pub fn record(mode: Mode) -> ResultOf<Saved> {
    let (name, _) = mode.violation().ok_or("expected a negative control")?;
    let counts = search(INPUT, mode, 28, None)?;
    let shortest = counts
        .failure_lengths
        .keys()
        .next()
        .ok_or("missing failure")?;
    // Start with the two round robins. Shrinking the reverse order can
    // reach a shorter trace than shrinking the first depth-first failure.
    let report = Cases::fixed([INPUT])
        .with(Config {
            limits: Limits {
                paths: 0,
                samples: 2,
                ..Limits::default()
            },
            shrink: 512,
            ..Config::single()
        })
        .seed(28)
        .check(name, |&input| model(input, mode, None), sim::Runtime::state);
    if report.status != Status::Failed || report.interrupted || report.shrink.limited {
        return Err(format!(
            "incomplete recording: {:?} {:?}",
            report.status, report.interruption
        )
        .into());
    }
    let saved = report
        .shrunk
        .or(report.first_failure)
        .ok_or("missing witness")?;
    if saved.trace().len() != *shortest {
        return Err(format!("recording missed the shortest failure ({shortest} decisions)").into());
    }
    replay(mode, &saved)?;
    Ok(saved)
}

fn validate(mode: Mode, saved: &Saved) -> ResultOf<(&'static str, &'static str)> {
    let (name, reason) = mode.violation().ok_or("expected a negative control")?;
    if saved.model() != name
        || saved.input() != &INPUT
        || saved.kind() != &sim::Failure::Root(reason.into())
    {
        return Err("unexpected model, input or failure".into());
    }
    Ok((name, reason))
}

pub fn replay(mode: Mode, saved: &Saved) -> ResultOf<Value> {
    let (name, reason) = validate(mode, saved)?;
    saved.replay_for(
        name,
        &INPUT,
        |&input| model(input, mode, None),
        sim::Runtime::state,
    )?;
    Ok(json!({
        "replay_mode": "controlled_path", "failure": reason,
        "decisions": saved.trace().len(), "states": saved.states().len(),
    }))
}

pub fn retry(mode: Mode, saved: &Saved) -> ResultOf<Value> {
    let (_, reason) = validate(mode, saved)?;
    let outcome = match live(*saved.input(), mode) {
        Ok(_) => "passed",
        Err(error) if error == reason => "same_failure",
        Err(error) => return Err(error.into()),
    };
    Ok(json!({"replay_mode": "input_only", "outcome": outcome, "input": saved.input()}))
}
