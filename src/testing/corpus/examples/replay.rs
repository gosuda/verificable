//! Compile the direct program once. Check historical cases in new processes
//! before consulting the ordinary result cache or drawing any fresh input.
use super::{Confirmation, Error, Summary, Witness, file, import, snapshot::Snapshot, storage};
use crate::testing::{
    Failure, Generation, Kind, MethodStatus, Status, TestReport, TestTarget, Tester,
    analyze::{File, Function},
    corpus::Outcome,
    generic,
    incremental::Work,
    program::{self, Flavor},
    run::Executable,
};
use std::{collections::HashSet, fs, time::Instant};

pub(super) struct Run<'a> {
    pub tester: &'a Tester,
    pub source: &'a str,
    pub file: &'a File,
    pub selected: &'a [&'a Function],
    pub function: Option<&'a str>,
    pub sample: bool,
    pub start: Instant,
    pub snapshot: &'a Snapshot,
}

#[derive(Default)]
pub(in crate::testing) struct History {
    inputs: u64,
    pub failures: Vec<Witness>,
}

impl History {
    // Only distinct confirmations spend the limit. This pass does not
    // contribute to the fresh generator's counters or its stopping rule.
    pub fn replay_saved(
        &mut self,
        snapshot: &Snapshot,
        native: &Executable<'_>,
        summary: &mut Summary,
        limit: usize,
    ) -> Result<(), Error> {
        if let Some((_, entry)) = snapshot.single_target() {
            let mut confirmed = HashSet::new();
            for case in entry.cases.iter().rev() {
                let next = self.failures.len();
                self.replay(native, 0, case, summary, true)?;
                if let Some(found) = self.failures.get(next)
                    && found.failure.reproduced
                {
                    confirmed.insert(found.cause());
                    if confirmed.len() == limit {
                        break;
                    }
                }
            }
        }
        snapshot.remaining().map(drop)
    }

    fn replay(
        &mut self,
        program: &Executable<'_>,
        index: usize,
        case: &storage::Case,
        summary: &mut Summary,
        search: bool,
    ) -> Result<(), Error> {
        let observe = || {
            let replay = if search {
                file::Replay::Confirm(program.seed)
            } else {
                file::Replay::Example(index)
            };
            replay.observe(program.runner, &program.program, &case.tape)
        };
        let found = observe()?;
        let outcome = match &found {
            None => Outcome::Stale,
            Some(result) => result.outcome(&case.input, &case.failure),
        };
        summary.replayed += 1;
        match outcome {
            Outcome::Stale => summary.stale += 1,
            Outcome::Passed => {
                summary.passed += 1;
                self.inputs += 1;
            }
            Outcome::SameFailure => summary.same_failure += 1,
            Outcome::DifferentFailure => summary.different_failure += 1,
        }
        let Some(observation) = found else {
            return Ok(());
        };
        if observation.failure.is_none() {
            return Ok(());
        }
        let second = if search {
            observation.confirm(program, &case.tape, true)
        } else {
            observe().map(|again| match again {
                Some(again) if again == observation => Confirmation::Confirmed,
                _ => Confirmation::Changed,
            })
        };
        // A display change can make the old input stale. A new failure on
        // that exact tape is still evidence against the current code.
        let witness = observation.witness(case.tape.clone(), false, &second)?;
        summary.unreproduced += usize::from(!witness.failure.reproduced);
        self.inputs += u64::from(witness.failure.kind != Kind::RequiresPanicked);
        if search || self.failures.is_empty() {
            self.failures.push(witness);
        }
        second.map(drop)
    }

    fn apply(self, target: &mut TestTarget, all: Option<&mut Vec<Failure>>) {
        if self.failures.is_empty() {
            return;
        }
        if let Some(output) = all {
            target.failure = self
                .failures
                .iter()
                .find(|w| w.failure.reproduced)
                .map(|w| w.failure.clone());
            output.extend(self.failures.into_iter().map(|w| w.failure));
            if target.failure.is_none() {
                target.methods[0].reason = Some("no saved failure could be confirmed".into());
                return;
            }
        } else {
            // An ordinary run retries stored inputs before drawing any new
            // ones and reports the first failure even if it changed.
            target.failure = self.failures.into_iter().next().map(|w| w.failure);
        }
        target.status = Status::Failed;
        target.methods[0].status = MethodStatus::Failed;
        target.methods[0].inputs = self.inputs;
        if target.generation.is_some() {
            target.generation = Some(Generation::Filter);
        }
    }
}

// Normal PBT confirms the failure kind in a new process. Persistence also
// requires the entire input and failure to agree with exact tape replay.
fn confirm(native: &Executable<'_>, index: usize, failure: &mut Failure) -> Result<(), Error> {
    if !failure.reproduced
        || import::file_kind(failure.kind.as_str()).is_none()
        || !storage::valid(&failure.replay)
    {
        return Ok(());
    }
    let result =
        file::Replay::Example(index).observe(native.runner, &native.program, &failure.replay)?;
    let confirmed = result.is_some_and(|observed| {
        observed.input.len() == failure.input.len()
            && failure
                .input
                .iter()
                .all(|(name, value)| observed.input.get(name) == Some(value))
            && observed.failure.is_some_and(|(kind, message, value)| {
                kind == failure.kind.as_str()
                    && message == failure.message
                    && value == failure.result
            })
    });
    failure.reproduced = confirmed;
    failure.shrunk &= confirmed;
    Ok(())
}

impl Run<'_> {
    pub fn execute(
        &self,
        report: &mut TestReport,
        summary: &mut Summary,
        prime: bool,
    ) -> Vec<Failure> {
        let runnable: Vec<_> = report
            .targets
            .iter()
            .enumerate()
            .filter_map(|(i, target)| (target.status == Status::Incomplete).then_some(i))
            .collect();
        let prepare = |report: &mut TestReport| {
            Work::new(
                self.tester,
                self.source,
                self.file,
                self.selected,
                runnable.clone(),
                report,
                self.sample,
            )
        };
        // Without history the ordinary lookup runs first. Compile only the
        // misses. Otherwise the program must exist before any lookup.
        let mut work = (!self.snapshot.has_cases() && !prime).then(|| prepare(report));
        let direct: Vec<_> = match &work {
            Some(pending) => pending.direct.clone(),
            None => runnable
                .iter()
                .copied()
                .filter(|&i| {
                    self.selected[i]
                        .plan
                        .as_ref()
                        .is_ok_and(|p| p.overlap.is_none())
                })
                .collect(),
        };
        let mut history: Vec<_> = direct.iter().map(|_| History::default()).collect();
        let tester = self.tester;
        let result = if direct.is_empty() {
            Ok(())
        } else {
            tester.verifier.workspace(self.start, |runner| {
                let functions: Vec<_> = direct.iter().map(|&i| self.selected[i]).collect();
                let program = match &work {
                    Some(pending) => program::generate_with_hints(
                        self.file,
                        &functions,
                        Flavor::Direct,
                        tester.edition,
                        &pending.hints,
                        None,
                    )?,
                    None => program::generate(
                        self.source,
                        self.file,
                        &functions,
                        Flavor::Direct,
                        tester.edition,
                    )?,
                };
                let native = tester.direct(runner, &program)?;
                fs::create_dir(runner.dir.join("run"))?;
                for (index, &i) in direct.iter().enumerate() {
                    let Some(entry) = self.snapshot.get(&report.targets[i].name) else {
                        continue;
                    };
                    for case in entry.cases.iter().rev() {
                        history[index].replay(&native, index, case, summary, prime)?;
                    }
                    entry.failed.set(!history[index].failures.is_empty());
                }
                if prime {
                    return Ok(());
                }
                self.snapshot.remaining()?;
                // Use every direct definition as a hint for fresh draws,
                // even when a saved input already failed one of the targets.
                let pending = work.get_or_insert_with(|| prepare(report));
                for (index, &i) in direct.iter().enumerate() {
                    let target = &mut report.targets[i];
                    if history[index].failures.is_empty() && target.status == Status::Incomplete {
                        tester.check(target, index, &native, &native)?;
                        if self.snapshot.get(&target.name).is_some()
                            && let Some(failure) = &mut target.failure
                        {
                            confirm(&native, index, failure)?;
                        }
                    }
                }
                pending.direct.clear();
                Ok(())
            })
        };

        let mut failures = Vec::new();
        for (&i, row) in direct.iter().zip(history) {
            row.apply(&mut report.targets[i], prime.then_some(&mut failures));
        }
        report.error = result.err();
        if prime {
            generic::finish(report);
            if let [target] = report.targets.as_slice()
                && target.name.contains("::<")
            {
                for failure in &mut failures {
                    failure.replay = generic::seal(&target.name, &failure.replay);
                }
            }
        } else {
            self.finish(work, report);
        }
        failures
    }

    fn finish(&self, work: Option<Work>, report: &mut TestReport) {
        let tester = self.tester;
        if let Some(work) = &work
            && report.error.is_none()
            && !work.tasks.is_empty()
        {
            report.error = tester
                .verifier
                .workspace(self.start, |runner| {
                    tester.execute(
                        self.source,
                        self.file,
                        runner,
                        self.selected,
                        (work, None),
                        report,
                    )
                })
                .err();
        }
        generic::finish(report);
        if let Some(work) = work
            && report.error.is_none()
        {
            work.store(report);
        }
        let provable: Vec<_> = report
            .targets
            .iter()
            .enumerate()
            .filter_map(|(i, t)| (t.status == Status::ProofRequired).then_some(i))
            .collect();
        if !provable.is_empty() {
            tester.prove(
                self.source,
                self.file,
                self.function,
                self.start,
                true,
                report,
                &provable,
            );
        }
    }
}
