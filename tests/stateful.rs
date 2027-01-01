use std::cell::Cell;
use verificable::testing::{
    cases::{Cases, Config, Generator},
    scenario::{self, Stop},
    schedule::Seed,
    stateful::{self, Bundle, Error, Limits, Machine, Status, ValueError},
};

#[path = "stateful/exhaustive.rs"]
mod exhaustive;
#[path = "stateful/refunds.rs"]
mod refunds;

#[test]
fn bundles_keep_consumed_ids_and_draw_only_live_results_in_stable_order() {
    let mut values = Bundle::default();
    for id in [usize::MAX, 42, 0, 7] {
        values.insert(id, format!("ticket {id}")).unwrap();
    }
    assert_eq!(
        values.insert(42, "replacement".into()),
        Err(ValueError::Duplicate(42))
    );
    assert_eq!(values.take(42).unwrap(), "ticket 42");
    assert_eq!(values.take(42), Err(ValueError::Consumed(42)));
    assert_eq!(
        values.insert(42, "reused".into()),
        Err(ValueError::Duplicate(42))
    );
    assert_eq!(values.get(6), Err(ValueError::Missing(6)));
    assert_eq!(values.len(), 3);
    assert_eq!(
        values.iter().map(|(id, _)| id).collect::<Vec<_>>(),
        [0, 7, usize::MAX]
    );
    let batch = Cases::generate(|g| values.draw(g))
        .with(Config {
            cases: 3,
            attempts: 3,
            ..Config::default()
        })
        .prepare();
    assert!(!batch.exhausted && batch.error.is_none());
    assert_eq!(
        batch.inputs().copied().collect::<Vec<_>>(),
        [Some(0), Some(usize::MAX), Some(7)]
    );
    drop(batch);
    for id in [0, 7, usize::MAX] {
        values.take(id).unwrap();
    }
    assert!(values.is_empty());
    let empty = Cases::generate(|g| values.draw(g))
        .with(Config {
            cases: 1,
            ..Config::default()
        })
        .prepare();
    assert_eq!(empty.inputs().next(), Some(&None));
}

#[derive(Default)]
enum Fault {
    #[default]
    None,
    NoRules,
    Draw,
    Invalid,
    MissingParent,
    Apply,
    Blocked,
    Step,
    Race,
}

// Two forced tasks per command. Stop at an exact command and task boundary
// to check the runner independently of a business rule or a random draw.
#[derive(Default)]
struct Probe {
    fault: Fault,
    id: Option<usize>,
    remaining: u8,
    fail_at: Option<(Option<usize>, u8)>,
    kind: u8,
    tag: u8,
}

impl Probe {
    fn failing(id: Option<usize>, remaining: u8) -> Self {
        Self {
            fail_at: Some((id, remaining)),
            ..Self::default()
        }
    }
}

impl Machine for Probe {
    type Rule = ();
    type Input = u8;
    type Task = bool;
    type Observation = (Option<usize>, u8, u8);
    type Failure = u8;

    fn enabled(&self) -> Vec<()> {
        if matches!(self.fault, Fault::NoRules) {
            vec![]
        } else {
            vec![()]
        }
    }

    fn draw(&self, (): (), g: &mut Generator) -> Result<u8, Error> {
        if matches!(self.fault, Fault::Draw) {
            return Err(Error::User("draw".into()));
        }
        Ok(g.any())
    }

    fn precondition(&self, (): (), _: &u8) -> Result<Vec<usize>, Error> {
        match self.fault {
            Fault::Invalid => Err(Error::Invalid("guard".into())),
            Fault::MissingParent => Ok(vec![0]),
            _ => Ok(vec![]),
        }
    }

    fn apply(&mut self, id: usize, (): (), _: &u8) -> Result<(), Error> {
        if matches!(self.fault, Fault::Apply) {
            return Err(Error::User("apply".into()));
        }
        self.id = Some(id);
        self.remaining = 2;
        Ok(())
    }

    fn runnable(&self) -> Option<Vec<bool>> {
        if matches!(self.fault, Fault::Blocked) {
            return Some(vec![]);
        }
        if matches!(self.fault, Fault::Race) && self.remaining == 2 {
            return Some(vec![false, true]);
        }
        (self.remaining > 0).then(|| vec![false])
    }

    fn step(&mut self, finish: bool) -> Result<(), Error> {
        if matches!(self.fault, Fault::Step) {
            return Err(Error::User("step".into()));
        }
        self.remaining = if finish { 0 } else { self.remaining - 1 };
        Ok(())
    }

    fn observe(&self) -> Self::Observation {
        (self.id, self.remaining, self.tag)
    }

    fn invariant(&self) -> Result<(), u8> {
        if self.fail_at == Some((self.id, self.remaining)) {
            Err(self.kind)
        } else {
            Ok(())
        }
    }
}

#[test]
fn setup_application_and_each_task_are_checked_before_any_more_work() {
    for (id, remaining, commands, decisions) in [
        (None, 0, 0, 0),
        (Some(0), 2, 1, 0),
        (Some(0), 1, 1, 1),
        (Some(0), 0, 1, 2),
        (Some(2), 1, 3, 5),
    ] {
        let fresh = || Probe::failing(id, remaining);
        let saved = stateful::run(0, Limits::default(), fresh()).unwrap();
        assert_eq!(saved.status, Status::Failed(0));
        assert_eq!(saved.commands.len(), commands);
        assert_eq!(saved.decisions(), decisions);
        assert_eq!(saved.observations.len(), 1 + commands + decisions);
        assert_eq!(saved.observations.last(), Some(&(id, remaining, 0)));
        let no_draw = || Probe {
            fault: Fault::Draw,
            ..fresh()
        };
        stateful::replay(no_draw(), &saved.commands, &saved).unwrap();
        let report = stateful::minimize(&saved, 100, no_draw).unwrap();
        assert_eq!(report.stop, Stop::LocalMinimum);
        assert_eq!(report.recording.commands.len(), usize::from(id.is_some()));
        assert_eq!(report.recording.commands.last().map(|s| s.id), id);
    }
}

#[test]
fn no_work_disabled_rules_rejections_and_callback_errors_are_distinct() {
    let trial = |fault| {
        stateful::run(
            0,
            Limits::default(),
            Probe {
                fault,
                ..Probe::default()
            },
        )
    };
    let idle = trial(Fault::NoRules).unwrap();
    assert!(idle.commands.is_empty());
    assert_eq!(idle.status, Status::NoRules);
    assert_eq!(idle.observations, [(None, 0, 0)]);
    assert!(matches!(
        stateful::minimize(&idle, 0, Probe::default),
        Err(scenario::Error::Incomplete(_))
    ));
    assert_eq!(trial(Fault::Draw), Err(Error::User("draw".into())));
    assert_eq!(trial(Fault::Invalid), Err(Error::Invalid("guard".into())));
    assert!(matches!(
        trial(Fault::MissingParent),
        Err(Error::Invalid(_))
    ));
    assert_eq!(trial(Fault::Apply), Err(Error::User("apply".into())));
    assert_eq!(trial(Fault::Blocked), Err(Error::Blocked(0)));
    assert_eq!(trial(Fault::Step), Err(Error::User("step".into())));
    assert_eq!(
        stateful::execute(Probe::default(), &[], &[]),
        Err(Error::NoWork)
    );
    assert_eq!(
        stateful::run(
            1,
            Limits {
                commands: 0,
                steps: 10
            },
            Probe::default()
        ),
        Err(Error::NoWork)
    );
}

#[test]
fn path_budget_counts_forced_tasks_across_commands_and_shrink_budget_counts_attempts() {
    let trial = |steps| stateful::run(0, Limits { commands: 2, steps }, Probe::default());
    assert_eq!(trial(0), Err(Error::StepLimit(0)));
    assert_eq!(trial(1), Err(Error::StepLimit(0)));
    assert_eq!(trial(2), Err(Error::StepLimit(1)));
    assert_eq!(trial(3), Err(Error::StepLimit(1)));
    let full = trial(4).unwrap();
    assert_eq!(full.status, Status::Sampled);
    assert_eq!(full.decisions(), 4);
    assert_eq!(
        stateful::minimize(&full, 20, Probe::default),
        Err(scenario::Error::Passed)
    );

    let fresh = || Probe::failing(Some(2), 2);
    let saved = stateful::run(0, Limits::default(), fresh()).unwrap();
    let mut damaged = saved.clone();
    damaged.step_limit = 3;
    assert_eq!(
        stateful::replay(fresh(), &saved.commands, &damaged),
        Err(Error::StepLimit(1))
    );
    assert!(matches!(
        stateful::minimize(&damaged, 20, fresh),
        Err(scenario::Error::ReplayFailed(_))
    ));
    for attempts in [0, 1] {
        let report = stateful::minimize(&saved, attempts, fresh).unwrap();
        assert_eq!(report.stop, Stop::AttemptLimit);
        assert_eq!(report.attempts, attempts);
        assert_eq!(report.replays, report.accepted + 2);
        assert_eq!(report.recording.status, saved.status);
    }
}

#[test]
fn a_shorter_preference_list_must_not_grow_the_concrete_schedule() {
    let fresh = || Probe {
        fault: Fault::Race,
        ..Probe::failing(Some(0), 0)
    };
    let saved = stateful::run(0, Limits::default(), fresh()).unwrap();
    assert_eq!(saved.decisions(), 1);
    assert!(saved.schedules[0][0].chosen);
    // Removing the only preference also fails, but takes two steps.
    let report = stateful::minimize(&saved, 10, fresh).unwrap();
    assert_eq!(report.stop, Stop::LocalMinimum);
    assert_eq!(report.accepted, 0);
    assert_eq!(report.recording, saved);
}

#[test]
fn final_replay_checks_both_the_violation_kind_and_complete_observations() {
    let baseline = || Probe::failing(Some(2), 2);
    let saved = stateful::run(0, Limits::default(), baseline()).unwrap();
    for change_kind in [true, false] {
        let calls = Cell::new(0);
        let result = stateful::minimize(&saved, 0, || {
            let mut machine = baseline();
            if calls.replace(calls.get() + 1) == 2 {
                if change_kind {
                    machine.kind = 1;
                } else {
                    machine.tag = 1;
                }
            }
            machine
        });
        assert_eq!(calls.get(), 3);
        let expected = if change_kind {
            Error::Outcome
        } else {
            Error::Observations
        };
        assert_eq!(
            result,
            Err(scenario::Error::ReplayFailed(expected.to_string()))
        );
    }
}

#[test]
fn candidate_interruptions_and_replay_drift_preserve_the_last_confirmed_failure() {
    let baseline = || Probe::failing(Some(2), 2);
    let saved = stateful::run(0, Limits::default(), baseline()).unwrap();
    for drift in [false, true] {
        let calls = Cell::new(0);
        let report = stateful::minimize(&saved, 10, || {
            let mut machine = baseline();
            match (calls.replace(calls.get() + 1), drift) {
                (2, false) => machine.fault = Fault::Apply,
                (3, true) => machine.tag = 1,
                _ => {}
            }
            machine
        })
        .unwrap();
        if drift {
            assert!(matches!(report.stop, Stop::ReplayFailed(_)));
        } else {
            assert!(matches!(report.stop, Stop::Incomplete(reason) if reason.contains("apply")));
        }
        assert_eq!((report.accepted, report.attempts), (0, 1));
        assert_eq!(report.recording, saved);
    }
}

#[test]
fn resolved_seed_and_existing_case_generator_both_reproduce_paths() {
    let limits = Limits {
        commands: 2,
        steps: 4,
    };
    let random = stateful::run(Seed::Random, limits, Probe::default()).unwrap();
    assert_eq!(
        random,
        stateful::run(random.seed.unwrap(), limits, Probe::default()).unwrap()
    );
    let batch = || {
        Cases::generate(|g| stateful::generate(g, limits, Probe::default()))
            .with(Config {
                cases: 16,
                ..Config::default()
            })
            .seed(42)
            .prepare()
    };
    let fixed = batch();
    assert!(fixed.error.is_none() && !fixed.exhausted);
    assert_eq!(fixed.inputs().len(), 16);
    assert!(fixed.inputs().eq(batch().inputs()));
    for trial in fixed.inputs() {
        let run = trial.as_ref().unwrap();
        assert_eq!(run.seed, None);
        stateful::replay(Probe::default(), &run.commands, run).unwrap();
    }
}
