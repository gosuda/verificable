//! Read only the private event stream. A successful process exit, a log
//! message or a partial stream cannot establish a match or a difference.
use super::{
    super::run::Executable, Observation, Status, Target, Tester, Witness, choices, generic,
};
use crate::Error;
use serde::Deserialize;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs,
    io::{BufRead, BufReader},
};

type Input = BTreeMap<String, String>;
type Failure = (String, String, Option<String>);

#[derive(Deserialize)]
struct Counts {
    inputs: u64,
    filtered: u64,
    attempts: u64,
    duplicates: u64,
    guided: u64,
    unchecked: u64,
}

#[derive(Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
enum Event {
    Case {
        replay: String,
    },
    Done {
        #[serde(flatten)]
        counts: Counts,
        exhaustive: bool,
        missed_probes: bool,
    },
    Fail {
        #[serde(flatten)]
        counts: Counts,
        kind: String,
        message: String,
        result: Option<String>,
        input: Input,
        replay: String,
        shrunk: bool,
        reproduced: bool,
    },
    Corpus {
        input: Input,
        replay: String,
        failure: Value,
    },
    Slow,
    Stale,
}

fn evidence() -> Error {
    Error::Evidence("incomplete or inconsistent behavior test events".into())
}

fn run(native: &Executable<'_>, index: usize, arguments: &[&str]) -> Result<(Event, u64), Error> {
    let path = native.runner.dir.join("behavior.jsonl");
    fs::File::create(&path)?;
    let (index, seed) = (index.to_string(), native.seed.to_string());
    let mut args = vec![&*index, "../behavior.jsonl", &*seed];
    args.extend_from_slice(arguments);
    native
        .runner
        .run_subject("behavior", &native.program, &args)?;
    let mut last = None;
    let mut cases = 0;
    let mut first = None;
    for line in BufReader::new(fs::File::open(path)?).lines() {
        if last.is_some() {
            return Err(evidence());
        }
        match serde_json::from_str::<Event>(&line?).map_err(|_| evidence())? {
            Event::Case { replay } => {
                cases += 1;
                first.get_or_insert(replay);
            }
            Event::Slow => return Err(Error::Timeout("behavior")),
            event => last = Some(event),
        }
    }
    let last = last.ok_or_else(evidence)?;
    if let ["corpus", token] = arguments
        && (cases > 1 || first.as_deref().is_some_and(|t| t != *token))
    {
        return Err(evidence());
    }
    Ok((last, cases))
}

fn count(target: &mut Target, counts: Counts) -> Result<(), Error> {
    let Counts {
        inputs,
        filtered,
        attempts,
        duplicates,
        guided,
        unchecked,
    } = counts;
    if unchecked != 0
        || guided > attempts
        || inputs
            .checked_add(filtered)
            .and_then(|c| c.checked_add(duplicates))
            .is_none_or(|c| c > attempts)
    {
        return Err(evidence());
    }
    target.inputs = inputs;
    target.filtered = filtered;
    target.attempts = attempts;
    target.duplicates = duplicates;
    target.guided = guided;
    Ok(())
}

enum Replay {
    Stale { filtered: bool },
    Passed,
    Failed(Input, Failure),
}

// The ordinary corpus replay validates both tape length and decoded values.
// It never silently changes the candidate or starts a new shrink search.
fn replay(native: &Executable<'_>, index: usize, token: &str) -> Result<Replay, Error> {
    match run(native, index, &["corpus", token])? {
        (Event::Stale, cases) => Ok(Replay::Stale {
            filtered: cases == 1,
        }),
        (
            Event::Corpus {
                input,
                replay,
                failure,
            },
            1,
        ) if replay == token => {
            if failure.is_null() {
                Ok(Replay::Passed)
            } else {
                let failure = serde_json::from_value(failure).map_err(|_| evidence())?;
                Ok(Replay::Failed(input, failure))
            }
        }
        _ => Err(evidence()),
    }
}

fn observations(result: Option<&str>) -> Result<Vec<Observation>, Error> {
    let values: Vec<Observation> =
        serde_json::from_str(result.ok_or_else(evidence)?).map_err(|_| evidence())?;
    if values.iter().any(|v| v.panicked == v.result.is_some()) {
        return Err(evidence());
    }
    Ok(values)
}

struct Candidate {
    input: Input,
    failure: Failure,
    token: String,
    shrunk: bool,
    repeated: bool,
}

fn record(
    native: &Executable<'_>,
    index: usize,
    target: &mut Target,
    candidate: Candidate,
) -> Result<(), Error> {
    let Candidate {
        input,
        failure,
        token,
        shrunk,
        repeated,
    } = candidate;
    if matches!(failure.0.as_str(), "uncomparable" | "incompatible_inputs") {
        // PBT counts a non-guard failure as one call. Keep any earlier
        // comparable inputs but do not count the unreadable observation.
        target.inputs = target.inputs.checked_sub(1).ok_or_else(evidence)?;
        target.stop(Status::Skipped, failure.1);
        return Ok(());
    }
    // Some values, like the process ID, only change between processes.
    // Require the same input and both complete observations, even when
    // the caller explicitly supplied --replay.
    let fresh = replay(native, index, &token)?;
    let reproduced = repeated
        && matches!(&fresh,
        Replay::Failed(args, details) if args == &input && details == &failure);
    record_witness(target, input, failure, token, shrunk, reproduced, fresh)
}

fn record_witness(
    target: &mut Target,
    input: Input,
    failure: Failure,
    token: String,
    shrunk: bool,
    reproduced: bool,
    fresh: Replay,
) -> Result<(), Error> {
    let (kind, message, result) = failure;
    let mut witness = Witness {
        side: None,
        differences: vec![],
        old: None,
        new: None,
        old_repeat: None,
        new_repeat: None,
        replay: if target.name.contains("::<") {
            generic::seal(&target.name, &token)
        } else {
            token
        },
        kind: kind.clone(),
        input,
        shrunk: shrunk && reproduced,
        reproduced,
    };
    match kind.as_str() {
        "unstable_requires" | "requires_panicked" => {
            if kind == "unstable_requires" {
                target.inputs = target.inputs.checked_sub(1).ok_or_else(evidence)?;
                target.stop(Status::Unstable, "requires disagreed with itself");
            } else {
                target.stop(Status::Incomplete, "requires panicked before a call");
            }
            witness.side = Some(message);
        }
        "unstable" => {
            let [a, b, a2, b2] = observations(result.as_deref())?
                .try_into()
                .map_err(|_| evidence())?;
            if a == a2 && b == b2 {
                return Err(evidence());
            }
            witness.side = Some(message);
            witness.old = Some(a);
            witness.new = Some(b);
            witness.old_repeat = Some(a2);
            witness.new_repeat = Some(b2);
            target.stop(Status::Unstable, "repeated calls disagreed");
        }
        "different" => {
            let [a, b] = observations(result.as_deref())?
                .try_into()
                .map_err(|_| evidence())?;
            if a == b {
                return Err(evidence());
            }
            if reproduced {
                if a.panicked != b.panicked {
                    witness.differences.push("panic");
                } else if a.result != b.result {
                    witness.differences.push("return");
                }
                if a.after != b.after {
                    witness.differences.push("mutation");
                }
                target.status = Status::Changed;
            } else {
                witness.kind = "unstable".into();
                if let Replay::Failed(args, (kind, _, result)) = fresh
                    && args == witness.input
                    && kind == "different"
                {
                    let [a2, b2] = observations(result.as_deref())?
                        .try_into()
                        .map_err(|_| evidence())?;
                    witness.side = match (a != a2, b != b2) {
                        (true, true) => Some("both".into()),
                        (true, false) => Some("old".into()),
                        (false, true) => Some("new".into()),
                        (false, false) => None,
                    };
                    witness.old_repeat = Some(a2);
                    witness.new_repeat = Some(b2);
                }
                target.stop(
                    Status::Unstable,
                    "a fresh run did not reproduce both results",
                );
            }
            witness.old = Some(a);
            witness.new = Some(b);
        }
        _ => return Err(evidence()),
    }
    target.witness = Some(witness);
    Ok(())
}

pub(super) fn check(
    tester: &Tester,
    native: &Executable<'_>,
    index: usize,
    target: &mut Target,
) -> Result<(), Error> {
    if let Some(token) = &tester.replay {
        match replay(native, index, token)? {
            Replay::Stale { filtered: true } => {
                target.filtered = 1;
                target.stop(Status::Incomplete, "requires rejected the replayed input");
            }
            Replay::Stale { filtered: false } => target.stop(
                Status::Incomplete,
                "the recording does not match these arguments",
            ),
            Replay::Passed => {
                target.inputs = 1;
                target.stop(
                    Status::Incomplete,
                    "the replayed input matched. Run without --replay to test the function",
                );
            }
            Replay::Failed(input, failure) => {
                target.inputs = u64::from(failure.0 != "requires_panicked");
                record(
                    native,
                    index,
                    target,
                    Candidate {
                        input,
                        failure,
                        token: token.clone(),
                        shrunk: false,
                        repeated: true,
                    },
                )?;
            }
        }
        return Ok(());
    }
    let args = [
        "explore",
        &tester.cases.to_string(),
        "65536",
        "v1-",
        "single",
    ];
    match run(native, index, &args)? {
        (
            Event::Done {
                counts,
                exhaustive,
                missed_probes,
            },
            cases,
        ) => {
            count(target, counts)?;
            if cases != target.inputs + target.filtered
                || cases + target.duplicates != target.attempts
            {
                return Err(evidence());
            }
            target.exhaustive = exhaustive;
            if missed_probes {
                target.stop(
                    Status::Incomplete,
                    "the budget ended before all requires boundary probes ran",
                );
            } else if target.inputs == 0 {
                target.stop(Status::Incomplete, "no input was accepted by both versions");
            } else if !exhaustive && target.inputs < tester.cases as u64 {
                target.stop(
                    Status::Incomplete,
                    format!(
                        "only {} of {} required common inputs ran",
                        target.inputs, tester.cases
                    ),
                );
            } else {
                target.status = Status::Tested;
            }
        }
        (
            Event::Fail {
                counts,
                kind,
                message,
                result,
                input,
                replay: token,
                shrunk,
                reproduced,
            },
            cases,
        ) if cases > 0 => {
            count(target, counts)?;
            if choices::decode(&token).is_none() {
                return Err(evidence());
            }
            let failure = (kind, message, result);
            record(
                native,
                index,
                target,
                Candidate {
                    input,
                    failure,
                    token,
                    shrunk,
                    repeated: reproduced,
                },
            )?;
        }
        _ => return Err(evidence()),
    }
    Ok(())
}
