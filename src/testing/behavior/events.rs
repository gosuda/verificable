//! Read only the private event stream. A successful process exit, a log
//! message or a partial stream cannot establish a match or a difference.
use super::{
    super::run::Executable, Observation, RequiresDifference, Status, Target, Tester, Witness,
    choices, generic,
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

fn run(
    native: &Executable<'_>,
    index: usize,
    arguments: &[&str],
    mut on_case: impl FnMut(&str),
) -> Result<(Event, u64), Error> {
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
                on_case(&replay);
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

impl Counts {
    fn validate(&self, cases: u64, failure: Option<&Candidate>) -> Result<(), Error> {
        // The ordinary runtime counts each failure as an input except for a
        // panicking precondition, which stopped the run before either body.
        let guard_panic = failure.is_some_and(|f| f.failure.0 == "requires_panicked");
        let checked = self
            .inputs
            .checked_add(self.filtered)
            .and_then(|n| n.checked_add(u64::from(guard_panic)))
            .ok_or_else(evidence)?;
        let drawn = checked.checked_add(self.duplicates).ok_or_else(evidence)?;
        if self.unchecked != 0
            || self.guided > self.attempts
            || drawn != self.attempts
            || checked > cases
            // Only a failure can have extra cases for simplification and confirmation.
            || failure.is_none() && checked != cases
            || failure.is_some() && checked == 0
        {
            return Err(evidence());
        }
        Ok(())
    }

    fn apply(&self, target: &mut Target) {
        target.inputs = self.inputs;
        target.filtered = self.filtered;
        target.attempts = self.attempts;
        target.duplicates = self.duplicates;
        target.guided = self.guided;
    }
}

struct Search {
    counts: Counts,
    exhaustive: bool,
    missed_probes: bool,
    failure: Option<Candidate>,
}

fn explore(
    native: &Executable<'_>,
    index: usize,
    cases: usize,
    limit: usize,
    on_case: impl FnMut(&str),
) -> Result<Search, Error> {
    let args = [
        "explore",
        &cases.to_string(),
        &limit.to_string(),
        "v1-",
        "single",
    ];
    let (event, cases) = run(native, index, &args, on_case)?;
    let search = match event {
        Event::Done {
            counts,
            exhaustive,
            missed_probes,
        } => Search {
            counts,
            exhaustive,
            missed_probes,
            failure: None,
        },
        Event::Fail {
            counts,
            kind,
            message,
            result,
            input,
            replay: token,
            shrunk,
            reproduced,
        } if choices::decode(&token).is_some() => Search {
            counts,
            exhaustive: false,
            missed_probes: false,
            failure: Some(Candidate {
                input,
                failure: (kind, message, result),
                token,
                shrunk,
                repeated: reproduced,
            }),
        },
        _ => return Err(evidence()),
    };
    search.counts.validate(cases, search.failure.as_ref())?;
    Ok(search)
}

enum Replay {
    Stale { filtered: bool },
    Passed(Input),
    Failed(Input, Failure),
}

// The ordinary corpus replay validates both tape length and decoded values.
// It never silently changes the candidate or starts a new shrink search.
fn replay(native: &Executable<'_>, index: usize, token: &str) -> Result<Replay, Error> {
    match run(native, index, &["corpus", token], |_| {})? {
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
                Ok(Replay::Passed(input))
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

impl Candidate {
    fn replay(input: Input, failure: Failure, token: String) -> Self {
        Self {
            input,
            failure,
            token,
            shrunk: false,
            repeated: true,
        }
    }
}

fn token_for(target: &Target, token: String) -> String {
    if target.name.contains("::<") {
        generic::seal(&target.name, &token)
    } else {
        token
    }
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
    if matches!(
        failure.0.as_str(),
        "uncomparable" | "incompatible_inputs" | "static_state"
    ) {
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
    let same =
        matches!(&fresh, Replay::Failed(args, details) if args == &input && details == &failure);
    let reproduced = repeated && same;
    if matches!(failure.0.as_str(), "different" | "requires_difference") {
        // A missing observation, an incompatible input or a failed shrink
        // does not show that either version disagreed with itself.
        let missing = match &fresh {
            Replay::Stale { filtered: false } => Some((
                Status::Incomplete,
                "the recording was stale on confirmation",
            )),
            Replay::Passed(args) | Replay::Failed(args, _) if args != &input => Some((
                Status::Skipped,
                "the recording produced different arguments on confirmation",
            )),
            Replay::Failed(_, (kind, reason, _))
                if matches!(
                    kind.as_str(),
                    "uncomparable" | "incompatible_inputs" | "static_state"
                ) =>
            {
                Some((Status::Skipped, reason.as_str()))
            }
            _ if same && !repeated => Some((
                Status::Incomplete,
                "the candidate did not survive simplification",
            )),
            _ => None,
        };
        if let Some((status, reason)) = missing {
            if target.witness.is_none() {
                target.stop(status, reason);
            }
            return Ok(());
        }
    }
    if failure.0 == "requires_difference" {
        if !matches!(failure.1.as_str(), "old" | "new") || failure.2.is_some() {
            return Err(evidence());
        }
        if reproduced {
            target.requires_difference = Some(RequiresDifference {
                old: failure.1 == "old",
                new: failure.1 == "new",
                input,
                replay: token_for(target, token),
            });
        } else if target.witness.is_none() {
            target.stop(
                Status::Unstable,
                "a fresh run did not reproduce both requires decisions",
            );
        }
        return Ok(());
    }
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
        replay: token_for(target, token),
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

fn finish(tester: &Tester, target: &mut Target, exhaustive: bool, missed_probes: bool) {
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
    target.exhaustive = exhaustive;
}

fn common(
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
            Replay::Passed(_) => {
                target.inputs = 1;
                target.stop(
                    Status::Incomplete,
                    "the replayed input matched. Run without --replay to test the function",
                );
            }
            Replay::Failed(input, failure) => {
                if failure.0 == "requires_difference" {
                    target.filtered = 1;
                    target.stop(Status::Incomplete, "requires rejected the replayed input");
                } else {
                    target.inputs = u64::from(failure.0 != "requires_panicked");
                }
                record(
                    native,
                    index,
                    target,
                    Candidate::replay(input, failure, token.clone()),
                )?;
            }
        }
        return Ok(());
    }
    let search = explore(native, index, tester.cases, 65_536, |_| {})?;
    search.counts.apply(target);
    if let Some(candidate) = search.failure {
        if candidate.failure.0 == "requires_difference" {
            // A stateful target stops at an admission change rather than
            // running a second search on an already affected process.
            target.inputs = target.inputs.checked_sub(1).ok_or_else(evidence)?;
            target.filtered += 1;
            target.stop(Status::Incomplete, "stopped at a change in requires");
        }
        record(native, index, target, candidate)?;
    } else {
        finish(tester, target, search.exhaustive, search.missed_probes);
    }
    Ok(())
}

// The ordinary runtime only counts filtered cases. Run the same generators
// and both predicates without bodies to retain an asymmetric decision while
// still testing the entire intersection in the primary run.
fn guards(
    tester: &Tester,
    native: &Executable<'_>,
    index: usize,
    target: &mut Target,
) -> Result<(), Error> {
    let candidate = if let Some(token) = &tester.replay {
        match replay(native, index, token)? {
            Replay::Failed(input, failure) => Candidate::replay(input, failure, token.clone()),
            Replay::Stale { filtered: true } => return Ok(()),
            Replay::Passed(_) => {
                target.stop(
                    Status::Unstable,
                    "requires accepted a previously rejected input",
                );
                return Ok(());
            }
            _ => return Err(evidence()),
        }
    } else {
        let search = explore(native, index, tester.cases, 65_536, |_| {})?;
        let Some(candidate) = search.failure else {
            if target.status == Status::Tested
                && (search.counts.inputs != target.inputs
                    || search.counts.filtered != target.filtered)
            {
                target.stop(Status::Unstable, "requires decisions changed between runs");
            }
            return Ok(());
        };
        candidate
    };
    if candidate.failure.0 == "requires_difference" {
        record(native, index, target, candidate)?;
    } else if target.status == Status::Tested {
        target.stop(
            Status::Incomplete,
            "could not reproduce the requires checks",
        );
    }
    Ok(())
}

// A fresh process per tape prevents one candidate from masking the next.
// Only the generator runs in the first process. Bound the number of starts
// and never report full coverage for a truncated or unobservable run.
fn isolated(
    tester: &Tester,
    native: &Executable<'_>,
    index: usize,
    target: &mut Target,
) -> Result<(), Error> {
    const LIMIT: usize = 16;
    let mut tapes = Vec::new();
    let search = explore(native, index + 1, tester.cases.min(LIMIT), LIMIT, |token| {
        if tapes.len() < LIMIT {
            tapes.push(token.to_owned());
        }
    })?;
    if search.failure.is_some() || search.counts.filtered != 0 {
        return Err(evidence());
    }
    search.counts.apply(target);
    target.inputs = 0;
    let mut skipped = None;
    for token in tapes {
        if choices::decode(&token).is_none() {
            return Err(evidence());
        }
        match replay(native, index, &token)? {
            Replay::Passed(_) => target.inputs += 1,
            Replay::Stale { filtered: true } => target.filtered += 1,
            Replay::Stale { filtered: false } => return Err(evidence()),
            Replay::Failed(input, failure) => {
                if failure.0 == "static_state" {
                    skipped = Some(failure.1);
                    continue;
                }
                let guard = failure.0 == "requires_difference";
                if guard {
                    target.filtered += 1;
                    if target.requires_difference.is_some() {
                        continue;
                    }
                } else {
                    target.inputs += u64::from(failure.0 != "requires_panicked");
                }
                record(
                    native,
                    index,
                    target,
                    Candidate::replay(input, failure, token),
                )?;
                if !guard || target.requires_difference.is_none() {
                    return Ok(());
                }
            }
        }
    }
    if let Some(reason) = skipped {
        target.stop(Status::Skipped, reason);
    } else if search.counts.inputs > LIMIT as u64 || !search.exhaustive && tester.cases > LIMIT {
        // All the isolated checks saw unchanged, readable atomics. A larger
        // search can still cover a read-only global. It starts from scratch
        // and the harness checks the snapshot after every individual call.
        // A single drift ends that search and cannot count as a match.
        if target.requires_difference.is_none() {
            return common(tester, native, index, target);
        }
        target.stop(
            Status::Incomplete,
            "the isolated input budget ended after a change in requires",
        );
    } else {
        finish(tester, target, search.exhaustive, search.missed_probes);
    }
    Ok(())
}

pub(super) fn check(
    tester: &Tester,
    native: &Executable<'_>,
    index: usize,
    has_statics: bool,
    target: &mut Target,
) -> Result<(), Error> {
    let index = 2 * index;
    if has_statics && tester.replay.is_none() {
        return isolated(tester, native, index, target);
    }
    common(tester, native, index, target)?;
    let has_guard = target.baseline_requires == Some(true) || target.current_requires == Some(true);
    let stopped_early = tester.replay.is_none() && target.status == Status::Changed;
    if !has_statics && has_guard && (target.filtered > 0 || stopped_early) {
        guards(tester, native, index + 1, target)?;
    }
    Ok(())
}
