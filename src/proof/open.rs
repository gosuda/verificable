//! An exhausted ladder is a verdict. Naming the failed obligations needs
//! additional, complete evidence for the exact proof that Lean processed.
use super::{NATIVE_TACTICS, Region, generate};
use crate::{Error, Selected, input::Input};
use serde::Deserialize;
use std::{
    fmt::Write,
    fs,
    hash::{BuildHasher, RandomState},
    path::Path,
    sync::LazyLock,
};

type Position = (usize, usize);

#[derive(Deserialize)]
#[serde(rename_all = "lowercase")]
enum Kind {
    Record,
    Goal,
    Error,
    Trace,
}

// Diagnostics.lean emits one tuple per JSON message, including every
// failure when separate residual goals fail at the same invocation.
#[derive(Deserialize)]
struct Location(Kind, Position, Option<Position>, usize);

#[derive(Default)]
struct Seen<'a> {
    record: Option<&'a str>,
    goals: usize,
    failures: usize,
    discharged: Option<usize>,
}

fn discharges(trace: &str) -> Option<usize> {
    let mut count = 0;
    for row in trace.lines() {
        if let Some(name) = row.strip_prefix("[vrml.ladder] discharged by ") {
            if !NATIVE_TACTICS.contains(&name) {
                return None;
            }
            count += 1;
        } else if !row.starts_with("[vrml.ladder] scalar_saturate: ") {
            return None;
        }
    }
    (!trace.is_empty()).then_some(count)
}

fn identify(
    regions: &[Region],
    locations: &str,
    mut transcript: &str,
) -> Option<Vec<(String, String)>> {
    let events: Vec<Location> = serde_json::from_str(locations).ok()?;
    let mut seen: Vec<_> = regions.iter().map(|_| Seen::default()).collect();
    for Location(kind, (line, column), stop, bytes) in events {
        // IO.println adds one newline *after* each complete JSON payload.
        let (data, rest) = transcript.split_at_checked(bytes)?;
        transcript = rest.strip_prefix('\n')?;
        let i = regions
            .partition_point(|r| r.theorem <= line)
            .checked_sub(1)?;
        let region = &regions[i];
        let row = &mut seen[i];
        // IO.println is attached to the theorem command, ppGoal to the
        // full tactic, and ladder errors and traces to the "vrml" literal.
        let using = region.tactic + 1;
        let end = Some((using, 16));
        match (kind, column) {
            (Kind::Record, 0)
                if line == region.theorem && stop.is_none() && row.record.is_none() =>
            {
                row.record = Some(data);
            }
            (Kind::Goal, 2) if line == region.tactic && stop == end && !data.is_empty() => {
                row.goals += 1;
            }
            (Kind::Error, 10) if line == using && stop == end && !data.is_empty() => {
                row.failures += 1;
            }
            (Kind::Trace, 10) if line == using && stop == end && row.discharged.is_none() => {
                row.discharged = Some(discharges(data)?);
            }
            _ => return None,
        }
    }
    if !transcript.is_empty() {
        return None;
    }
    let mut open = Vec::new();
    for (region, row) in regions.iter().zip(seen) {
        let name = &region.label;
        let goals = row.goals;
        if row.discharged.is_some() != (goals > 0)
            || goals != row.failures + row.discharged.unwrap_or_default()
        {
            return None;
        }
        let mut expected = format!("VERIFICABLE GOALS {name} {goals}\n");
        if row.failures == 0 {
            let closer = if goals == 0 { "hax_mvcgen" } else { "vrml" };
            writeln!(
                expected,
                "VERIFICABLE CLOSED {name} hax_mvcgen 1 {goals} {closer}"
            )
            .unwrap();
        } else {
            let (function, kind) = name
                .strip_suffix(".calls")
                .map_or((name.as_str(), "spec"), |n| (n, "calls"));
            open.push((function.to_owned(), kind.to_owned()));
        }
        if row.record? != expected {
            return None;
        }
    }
    (!open.is_empty()).then_some(open)
}

fn checked(
    lean: &Path,
    input: &Input<'_>,
    selected: &[Selected],
    locations: &str,
    transcript: &str,
) -> Option<Vec<(String, String)>> {
    let template =
        fs::read_to_string(lean.join("Subject/Extraction/ProofObligations.lean")).ok()?;
    let (script, _) = generate(&input.targets, &template, selected, &input.direct_calls).ok()?;
    if fs::read(lean.join("VerificableProof.lean")).ok()? != script.text.as_bytes() {
        return None;
    }
    identify(&script.regions, locations, transcript)
}

// OpenGoals has a public, mutable String field. Bind the checked summary
// to that transcript in this process so raw tool output, pasted labels or
// later edits cannot be mistaken for an attribution made by the verifier.
// This tag is never used to accept a proof.
fn tag(summary: &str, transcript: &str) -> u64 {
    static STATE: LazyLock<RandomState> = LazyLock::new(RandomState::new);
    STATE.hash_one((summary, transcript))
}

const SUMMARY: &str = "VERIFICABLE OPEN ";
const LOCATIONS: &str = "VERIFICABLE LOCATIONS ";
const VERDICT: &str = "DIAGNOSTICS OPEN\n";

fn split(log: &str) -> Option<(&str, &str)> {
    let content = log.strip_suffix(VERDICT)?.strip_suffix('\n')?;
    let (transcript, line) = content.split_at(content.rfind('\n')? + 1);
    Some((transcript, line.strip_prefix(LOCATIONS)?))
}

pub(crate) fn open_goals(
    lean: &Path,
    input: &Input<'_>,
    selected: &[Selected],
    log: String,
) -> Error {
    let Some((transcript, locations)) = split(&log) else {
        return Error::OpenGoals { diagnostic: log };
    };
    let mut diagnostic = format!("{transcript}{VERDICT}");
    if !transcript.lines().any(|line| line.starts_with(LOCATIONS))
        && let Some(names) = checked(lean, input, selected, locations, transcript)
    {
        let summary = serde_json::to_string(&names).unwrap();
        let stamp = tag(&summary, &diagnostic);
        diagnostic.insert_str(0, &format!("{SUMMARY}{stamp:016x} {summary}\n"));
    }
    Error::OpenGoals { diagnostic }
}

impl Error {
    /// The extracted function name and obligation kind (`spec` or `calls`)
    /// for each open declaration, once in generated proof order.
    ///
    /// Returns `None` for other errors, incomplete or inconsistent evidence,
    /// and diagnostics edited or imported from another process. An open
    /// obligation does not establish a counterexample or a failing call site.
    pub fn open_obligations(&self) -> Option<Vec<(String, String)>> {
        let Self::OpenGoals { diagnostic } = self else {
            return None;
        };
        let (header, transcript) = diagnostic.strip_prefix(SUMMARY)?.split_once('\n')?;
        let (stamp, summary) = header.split_once(' ')?;
        if stamp != format!("{:016x}", tag(summary, transcript)) {
            return None;
        }
        serde_json::from_str(summary).ok()
    }
}

#[cfg(test)]
mod tests;
