use super::{
    Error, Limits, Machine, Run, RunOf, Status, Step, execute, replay,
    runner::{Source, evaluate},
};
use crate::testing::scenario::{self, Outcome, Report};
use std::{cell::Cell, collections::BTreeMap};

/// A deletion candidate. Indices refer to the original [`Run`]. The enclosing
/// [`Step`] ID in the reduction report numbers parts, independently of the
/// command IDs kept in [`Report::recording`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Part {
    Command(usize),
    /// A preference for the selected task at a point in this command.
    Choice {
        command: usize,
        decision: usize,
    },
}

fn parts<C, I, S, K>(run: &Run<C, I, S, K>) -> Result<Vec<Step<Part>>, scenario::Error<K>> {
    run.validate()
        .map_err(|error| scenario::Error::ReplayFailed(error.to_string()))?;
    let mut ids = BTreeMap::new();
    let mut parts = Vec::new();
    for (command, step) in run.commands.iter().enumerate() {
        let id = parts.len();
        let mut part = Step::new(id, Part::Command(command));
        for &prerequisite in &step.requires {
            let Some(&parent) = ids.get(&prerequisite) else {
                return Err(scenario::Error::MissingPrerequisite {
                    id: step.id,
                    prerequisite,
                });
            };
            part.requires.push(parent);
        }
        if ids.insert(step.id, id).is_some() {
            return Err(scenario::Error::DuplicateId(step.id));
        }
        parts.push(part);
        for decision in 0..run.schedules[command].len() {
            parts.push(Step::new(parts.len(), Part::Choice { command, decision }).requires(id));
        }
    }
    Ok(parts)
}

fn select<C: Clone, I: Copy, S, K>(
    run: &Run<C, I, S, K>,
    candidate: &[Step<Part>],
) -> (Vec<Step<C>>, Vec<Vec<I>>) {
    let mut commands = Vec::new();
    let mut hints = Vec::new();
    for part in candidate {
        match part.operation {
            Part::Command(index) => {
                commands.push(run.commands[index].clone());
                hints.push(Vec::new());
            }
            Part::Choice { command, decision } => {
                // Deletions preserve order and every choice requires its command.
                let tasks = hints.last_mut().expect("choice follows its command");
                tasks.push(run.schedules[command][decision].chosen);
            }
        }
    }
    (commands, hints)
}

/// Use [`scenario::minimize`] to delete commands and schedule preferences in
/// one search. Removing a command also removes its choices and transitive
/// dependents. Arguments and original command IDs survive unchanged. A
/// candidate uses the remaining task IDs in order within each command,
/// choosing the first runnable task for missing or unavailable preferences.
/// Each candidate gets the original schedule budget. A blocked or overlong
/// candidate or a user error stops the search as incomplete. A completed
/// candidate that needs more decisions than the last confirmed failure is
/// rejected, even if its list of preferences is shorter.
///
/// Only the same violation kind can be accepted. The original and every
/// accepted candidate must replay on fresh state with exact decisions and
/// observations. The last recording is checked once more before returning,
/// included in [`Report::replays`]. This final check can also return an error.
/// `max_attempts` limits candidate evaluations, excluding the original and
/// strict replays. Pass a constructor that resets **all** state on each call.
///
/// [`LocalMinimum`](scenario::Stop::LocalMinimum) only rules out deleting a
/// single retained part with its dependents under this policy. The report
/// lengths count commands plus retained preferences. A forced or default
/// decision can recur without a preference. Inspect `report.recording` for
/// actual command and decision counts. Neither can grow. There is no
/// guarantee of a global minimum. Check `report.stop`.
pub fn minimize<M: Machine>(
    saved: &RunOf<M>,
    max_attempts: usize,
    fresh: impl Fn() -> M,
) -> Result<Report<Part, RunOf<M>>, scenario::Error<M::Failure>> {
    let kind = match &saved.status {
        Status::Failed(kind) => kind,
        Status::NoRules if saved.commands.is_empty() => {
            return Err(scenario::Error::Incomplete("no enabled rule".into()));
        }
        _ => return Err(scenario::Error::Passed),
    };
    let original = parts(saved)?;
    let confirmed_decisions = Cell::new(saved.decisions());
    let try_path = |machine: M, candidate: &[Step<Part>]| {
        let (commands, hints) = select(saved, candidate);
        let limits = Limits {
            commands: commands.len(),
            steps: saved.step_limit,
        };
        let result = if candidate.len() == original.len() {
            execute(machine, &commands, &saved.schedules)
        } else {
            evaluate(machine, limits, Source::Simplify(&commands, &hints))
        };
        match result {
            Ok(mut recording) => {
                let Status::Failed(kind) = &recording.status else {
                    return Outcome::Passed;
                };
                if recording.decisions() > confirmed_decisions.get() {
                    return Outcome::Rejected;
                }
                if candidate.len() == original.len() {
                    recording.seed = saved.seed;
                }
                recording.step_limit = saved.step_limit;
                Outcome::Failed {
                    kind: kind.clone(),
                    recording,
                }
            }
            Err(Error::Invalid(_) | Error::Value(_) | Error::NoWork | Error::Trailing) => {
                Outcome::Rejected
            }
            Err(error) => Outcome::Incomplete(error.to_string()),
        }
    };
    let confirm = |machine: M, candidate: &[Step<Part>], recording: &RunOf<M>| {
        if candidate.len() == original.len() && recording.observations != saved.observations {
            return Err(Error::Observations.to_string());
        }
        let (commands, _) = select(saved, candidate);
        replay(machine, &commands, recording).map_err(|error| error.to_string())?;
        match &recording.status {
            Status::Failed(kind) => {
                confirmed_decisions.set(recording.decisions());
                Ok(kind.clone())
            }
            _ => Err(Error::Outcome.to_string()),
        }
    };
    let mut report = scenario::minimize(
        &original,
        kind.clone(),
        max_attempts,
        &fresh,
        try_path,
        confirm,
    )?;
    confirm(fresh(), &report.reduced, &report.recording).map_err(scenario::Error::ReplayFailed)?;
    report.replays += 1;
    Ok(report)
}
