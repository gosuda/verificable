use super::{Command, Error, Generator, Limits, Machine, Run, RunOf, Status, Step, StepOf};
use crate::testing::schedule::{self, Decision, Model, Outcome, Seed};
use std::collections::BTreeSet;

/// Sample a path from one seed. The first command already uses seeded
/// draws. The numeric seed in the result suffices to repeat deterministic
/// generation with the same limits, machine and implementation.
pub fn run<M: Machine>(
    seed: impl Into<Seed>,
    limits: Limits,
    machine: M,
) -> Result<RunOf<M>, Error> {
    let seed = seed.into().resolve();
    // Skip the boundary cases used at the beginning of a Cases batch.
    let mut g = Generator::new(usize::MAX, seed);
    let mut result = generate(&mut g, limits, machine)?;
    result.seed = Some(seed);
    Ok(result)
}

/// Use an existing [`Generator`], for example in
/// [`Cases::generate`](crate::testing::cases::Cases::generate). That batch
/// starts with boundary draws and retains distinct inputs. Check the batch
/// for exhaustion and handle each generated `Result` separately.
pub fn generate<M: Machine>(
    g: &mut Generator,
    limits: Limits,
    machine: M,
) -> Result<RunOf<M>, Error> {
    if limits.commands == 0 {
        return Err(Error::NoWork);
    }
    evaluate(machine, limits, Source::Generate(g))
}

/// Run supplied commands and exact schedules against fresh state. Recheck
/// rule eligibility and prerequisites. A missing, extra or changed choice
/// cannot be filled in. Use this to test a proposed fix on the same path.
/// Use [`replay`] to check that the old observations and outcome still match.
pub fn execute<M: Machine>(
    machine: M,
    commands: &[StepOf<M>],
    schedules: &[Vec<Decision<M::Task>>],
) -> Result<RunOf<M>, Error> {
    if commands.len() != schedules.len() {
        return Err(Error::Schedules);
    }
    let limits = Limits {
        commands: commands.len(),
        steps: schedules.iter().map(Vec::len).sum(),
    };
    evaluate(machine, limits, Source::Exact(commands, schedules))
}

/// Bind this replay to the expected commands, including IDs, arguments and
/// prerequisites. Compare the full schedules, observations and outcome,
/// including the exact violation kind. A changed seed alone is irrelevant.
pub fn replay<M: Machine>(
    machine: M,
    commands: &[StepOf<M>],
    saved: &RunOf<M>,
) -> Result<(), Error> {
    if commands != saved.commands {
        return Err(Error::Input);
    }
    saved.validate()?;
    let actual = execute(machine, commands, &saved.schedules)?;
    if actual.status != saved.status {
        return Err(Error::Outcome);
    }
    if actual.observations != saved.observations {
        return Err(Error::Observations);
    }
    Ok(())
}

pub(super) enum Source<'a, M: Machine> {
    Generate(&'a mut Generator),
    Exact(&'a [StepOf<M>], &'a [Vec<Decision<M::Task>>]),
    Simplify(&'a [StepOf<M>], &'a [Vec<M::Task>]),
}

impl<M: Machine> Source<'_, M> {
    fn command(
        &mut self,
        machine: &M,
        index: usize,
        seen: &mut BTreeSet<usize>,
    ) -> Result<Option<StepOf<M>>, Error> {
        let mut enabled = machine.enabled();
        let (id, operation, expected) = match self {
            Self::Generate(g) => {
                if enabled.is_empty() {
                    return Ok(None);
                }
                enabled.sort_unstable();
                enabled.dedup();
                let rule = enabled[g.number((enabled.len() - 1) as u64) as usize];
                let input = machine.draw(rule, g)?;
                (index, Command { rule, input }, None)
            }
            Self::Exact(commands, _) | Self::Simplify(commands, _) => {
                let step = &commands[index];
                if !enabled.contains(&step.operation.rule) {
                    return Err(Error::Invalid(format!(
                        "rule disabled at command {}",
                        step.id
                    )));
                }
                (step.id, step.operation.clone(), Some(&step.requires))
            }
        };
        let mut requires = machine.precondition(operation.rule, &operation.input)?;
        requires.sort_unstable();
        requires.dedup();
        if expected.is_some_and(|ids| *ids != requires) {
            return Err(Error::Invalid(format!(
                "prerequisites changed at command {id}"
            )));
        }
        if let Some(missing) = requires.iter().find(|p| !seen.contains(*p)) {
            return Err(Error::Invalid(format!(
                "command {id} requires earlier command {missing}"
            )));
        }
        if !seen.insert(id) {
            return Err(Error::Invalid(format!("duplicate command ID {id}")));
        }
        Ok(Some(Step {
            id,
            operation,
            requires,
        }))
    }

    fn schedule(
        &mut self,
        checked: &mut Checked<'_, M>,
        index: usize,
        remaining: usize,
    ) -> schedule::Run<M::Task, Halt<M::Failure>> {
        match self {
            Self::Generate(g) => schedule::drive(checked, remaining, &[], |ready| {
                Some(g.number((ready.len() - 1) as u64) as usize)
            }),
            Self::Exact(_, schedules) => schedule::replay(checked, &schedules[index]),
            Self::Simplify(_, hints) => {
                let mut next = hints[index].iter();
                schedule::drive(checked, remaining, &[], |ready| {
                    Some(
                        next.next()
                            .and_then(|task| ready.binary_search(task).ok())
                            .unwrap_or(0),
                    )
                })
            }
        }
    }
}

enum Halt<K> {
    Violation(K),
    Problem(Error),
}

// One schedule per command. prepare checks the immediate effect, including
// synchronous commands for which there are no decisions to make.
struct Checked<'a, M: Machine> {
    machine: &'a mut M,
    observations: &'a mut Vec<M::Observation>,
}

impl<M: Machine> Model for Checked<'_, M> {
    type Id = M::Task;
    type Failure = Halt<M::Failure>;

    fn prepare(&mut self) -> Result<(), Self::Failure> {
        self.observations.push(self.machine.observe());
        self.machine.invariant().map_err(Halt::Violation)
    }

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        self.machine.runnable()
    }

    fn step(&mut self, task: Self::Id) -> Result<(), Self::Failure> {
        self.machine.step(task).map_err(Halt::Problem)?;
        self.prepare()
    }
}

pub(super) fn evaluate<M: Machine>(
    mut machine: M,
    limits: Limits,
    mut source: Source<'_, M>,
) -> Result<RunOf<M>, Error> {
    let mut result = Run {
        seed: None,
        commands: Vec::new(),
        schedules: Vec::new(),
        observations: vec![machine.observe()],
        status: Status::Sampled,
        step_limit: limits.steps,
    };
    let mut remaining = limits.steps;
    let mut seen = BTreeSet::new();
    if let Err(kind) = machine.invariant() {
        result.status = Status::Failed(kind);
    }
    for index in 0..limits.commands {
        if matches!(result.status, Status::Failed(_)) {
            if !matches!(source, Source::Generate(_)) {
                return Err(Error::Trailing);
            }
            break;
        }
        let Some(step) = source.command(&machine, index, &mut seen)? else {
            result.status = Status::NoRules;
            return Ok(result);
        };
        let id = step.id;
        machine.apply(id, step.operation.rule, &step.operation.input)?;
        result.commands.push(step);
        let mut checked = Checked {
            machine: &mut machine,
            observations: &mut result.observations,
        };
        let path = source.schedule(&mut checked, index, remaining);
        remaining -= path.trace.len();
        result.schedules.push(path.trace);
        match path.outcome {
            Outcome::Failed(Halt::Violation(kind)) => result.status = Status::Failed(kind),
            Outcome::Failed(Halt::Problem(error)) => return Err(error),
            Outcome::Diverged(mismatch) => {
                return Err(Error::Schedule {
                    command: id,
                    mismatch,
                });
            }
            Outcome::StepLimit => return Err(Error::StepLimit(id)),
            Outcome::Blocked => return Err(Error::Blocked(id)),
            Outcome::Complete => {}
        }
    }
    if matches!(result.status, Status::Sampled) {
        if machine.enabled().is_empty() {
            result.status = Status::NoRules;
        } else if result.commands.is_empty() {
            return Err(Error::NoWork);
        }
    }
    Ok(result)
}
