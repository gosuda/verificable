//! The parent writes one numeric request per input. The standalone worker
//! returns one line per attempted path and a summary after each search.
use super::{Decision, Error, Program, Run, Step, fs, invalid, schedule::Limits, wire};
use std::fmt::Write;

/// Only the constructor value and literal arguments vary. Spawn order,
/// operation sites and the compiled worker body stay fixed.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Input {
    pub initial: u64,
    pub amounts: Vec<u64>,
}

/// An independent budget and sampling seed for one input on one program.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub input: Input,
    pub seed: u64,
    pub limits: Limits,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Snapshot {
    pub value: u64,
    pub returns: Vec<Option<bool>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[must_use]
pub struct Execution {
    pub run: Run<Step, ()>,
    /// After setup and after each decision, including a failing operation.
    pub states: Vec<Snapshot>,
}

/// Unlike the grouped [super::Report], this retains every attempted path.
#[derive(Debug, PartialEq, Eq)]
#[must_use]
pub struct Exploration {
    pub plan: Plan,
    /// Completed and failed paths, including samples.
    pub paths: usize,
    pub samples: usize,
    /// Systematic exploration ran out of paths, even if sampling was off.
    pub truncated: bool,
    pub executions: Vec<Execution>,
}

impl Exploration {
    /// A stopped path follows all counted paths.
    pub fn interrupted(&self) -> Option<&Execution> {
        self.executions.get(self.paths)
    }

    pub fn exhaustive(&self) -> bool {
        !self.truncated && self.interrupted().is_none()
    }
}

type Row = (usize, Option<u64>, String, Vec<(u64, Vec<Option<bool>>)>);

fn execution(line: &str, arity: usize) -> Result<Execution, Error> {
    let (code, seed, token, states): Row = serde_json::from_str(line).map_err(|_| invalid())?;
    let trace = wire::decode(&token).ok_or_else(invalid)?;
    let outcome = wire::OUTCOMES.get(code).ok_or_else(invalid)?.clone();
    if states.len() != trace.len() + 1 || states.iter().any(|(_, calls)| calls.len() != arity) {
        return Err(invalid());
    }
    Ok(Execution {
        run: Run {
            seed,
            trace,
            outcome,
        },
        states: states
            .into_iter()
            .map(|(value, returns)| Snapshot { value, returns })
            .collect(),
    })
}

impl Program {
    /// The literal values supplied by the original scenario.
    pub fn original_input(&self) -> &Input {
        &self.original
    }

    fn request(&self, text: &mut String, mode: &str, plan: &Plan) -> Result<(), Error> {
        let Limits {
            paths,
            samples,
            steps,
        } = plan.limits;
        if plan.input.amounts.len() != self.original.amounts.len() {
            return Err(Error::Input(
                "thread input must match the number of spawns".into(),
            ));
        }
        if steps > super::schedule::STEPS {
            return Err(Error::Input(
                "thread batch exceeds 256 steps per path".into(),
            ));
        }
        write!(
            text,
            "{mode} {} {paths} {samples} {steps} {}",
            plan.seed, plan.input.initial
        )
        .unwrap();
        for amount in &plan.input.amounts {
            write!(text, " {amount}").unwrap();
        }
        text.push('\n');
        Ok(())
    }

    fn submit(&mut self, text: &str) -> Result<String, Error> {
        fs::write(self.workspace.dir().join("run/requests"), text)?;
        self.execute(&["batch"])
    }

    /// Run up to 1024 inputs in order in one process, starting every path
    /// from fresh state. The batch refuses more than 256 steps per path
    /// or one million observed call results across all snapshots.
    pub fn explore_batch(&mut self, plans: &[Plan]) -> Result<Vec<Exploration>, Error> {
        if plans.is_empty() {
            return Ok(Vec::new());
        }
        if plans.len() > 1024 {
            return Err(Error::Input("thread batch exceeds 1024 inputs".into()));
        }
        let mut text = String::new();
        for plan in plans {
            self.request(&mut text, "search", plan)?;
        }
        let output = self.submit(&text)?;
        let mut lines = output.lines();
        let mut reports = Vec::with_capacity(plans.len());
        for plan in plans {
            let mut executions = Vec::new();
            let (paths, samples, truncated): (usize, usize, bool) = loop {
                let line = lines.next().ok_or_else(invalid)?;
                if let Some(summary) = line.strip_prefix("end ") {
                    break serde_json::from_str(summary).map_err(|_| invalid())?;
                }
                executions.push(execution(line, plan.input.amounts.len())?);
            };
            if samples > paths || !(paths..=paths.saturating_add(1)).contains(&executions.len()) {
                return Err(invalid());
            }
            reports.push(Exploration {
                plan: plan.clone(),
                paths,
                samples,
                truncated,
                executions,
            });
        }
        if lines.next().is_some() {
            return Err(invalid());
        }
        Ok(reports)
    }

    fn single(
        &mut self,
        input: &Input,
        mode: &str,
        seed: u64,
        steps: usize,
    ) -> Result<Execution, Error> {
        let mut text = String::new();
        let limits = Limits {
            steps,
            ..Limits::default()
        };
        self.request(
            &mut text,
            mode,
            &Plan {
                input: input.clone(),
                seed,
                limits,
            },
        )?;
        execution(&self.submit(&text)?, input.amounts.len())
    }

    /// Draw a single path for this input.
    pub fn run_input(
        &mut self,
        input: &Input,
        seed: u64,
        steps: usize,
    ) -> Result<Execution, Error> {
        self.single(input, "run", seed, steps)
    }

    /// Replay the raw choices on these values without drawing a seed.
    /// A changed input or result may admit exactly the same decisions.
    /// Compare the saved input, outcome and snapshots separately.
    pub fn replay_input(
        &mut self,
        input: &Input,
        trace: &[Decision<Step>],
    ) -> Result<Execution, Error> {
        self.single(input, &wire::encode(trace), 0, trace.len())
    }
}
