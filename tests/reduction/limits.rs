use super::*;

fn limits(paths: usize, steps: usize) -> Limits {
    Limits {
        paths,
        steps,
        samples: usize::MAX,
    }
}

#[test]
fn samples_never_extend_the_path_budget() {
    for (paths, visits, truncated) in [(0, 0, true), (1, 1, true), (1680, 1680, false)] {
        let mut starts = 0;
        let report = reduction::explore(
            limits(paths, 9),
            || {
                starts += 1;
                Workers {
                    known: false,
                    ..workers(false)
                }
            },
            |_, path| assert_eq!(path.outcome, Outcome::Complete),
        );
        assert_eq!(starts, usize::from(paths != 0));
        assert_eq!(report.paths, visits);
        assert_eq!(report.truncated, truncated);
        assert_eq!(report.exhaustive, !truncated);
    }
}

#[test]
fn interrupted_prefixes_are_counted_without_hiding_another_failure() {
    let (report, ends) = reduced(workers(true), limits(3, 1));
    let outcomes: Vec<_> = ends.into_iter().map(|(_, end)| end).collect();
    assert_eq!(
        outcomes,
        [
            Outcome::StepLimit,
            Outcome::StepLimit,
            Outcome::Failed("forbidden first worker"),
        ]
    );
    assert_eq!((report.paths, report.steps), (3, 3));
    assert!(report.truncated && !report.exhaustive);
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Countdown(Option<usize>);

impl schedule::Model for Countdown {
    type Id = usize;
    type Failure = &'static str;

    fn prepare(&mut self) -> Result<(), Self::Failure> {
        self.0.ok_or("no initial state").map(|_| ())
    }

    fn runnable(&self) -> Option<Vec<usize>> {
        (self.0.unwrap() != 0).then(|| vec![0])
    }

    fn step(&mut self, _: usize) -> Result<(), Self::Failure> {
        *self.0.as_mut().unwrap() -= 1;
        Ok(())
    }
}

impl Model for Countdown {
    type Key = ();
}

#[test]
fn setup_and_completion_precede_the_step_limit_even_on_deep_paths() {
    for (left, steps, expected) in [
        (None, 0, Outcome::Failed("no initial state")),
        (Some(0), 0, Outcome::Complete),
        (Some(1), 0, Outcome::StepLimit),
        (Some(100_000), 100_000, Outcome::Complete),
    ] {
        let (report, ends) = reduced(Countdown(left), limits(usize::MAX, steps));
        assert_eq!(ends[0].1, expected);
        assert_eq!((report.paths, report.steps), (1, steps));
        assert_eq!(report.truncated, expected == Outcome::StepLimit);
        assert_eq!(report.exhaustive, !report.truncated);
    }
}
