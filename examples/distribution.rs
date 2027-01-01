// Run with `cargo run --locked --example distribution`.
// One request ID per input. A retry must return the original receipt.
use verificable::testing::{
    cases::{Batch, Cases, Execution},
    distribution::{Distribution, Error, Mode, Phase, Report, Requirement, Unit, classify},
    schedule::{self, Model, Outcome},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Step {
    Commit,
    Deliver,
    LoseReply,
    Retry,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct Refund {
    amount: u32,
    receipt: Option<u32>,
    paid: u64,
    delivered: bool,
    lost: bool,
    retried: bool,
}

impl Refund {
    fn new(amount: u32) -> Self {
        Self {
            amount,
            ..Self::default()
        }
    }

    fn save(&mut self) -> u32 {
        *self.receipt.get_or_insert_with(|| {
            self.paid += u64::from(self.amount);
            self.amount
        })
    }

    fn labels(&self) -> impl Iterator<Item = &'static str> {
        [
            self.receipt.is_none().then_some("condition_unreached"),
            (self.receipt.is_some() && self.lost).then_some("lost_after_commit"),
            self.retried.then_some("retry"),
        ]
        .into_iter()
        .flatten()
    }
}

impl Model for Refund {
    type Id = Step;
    type Failure = &'static str;

    fn runnable(&self) -> Option<Vec<Step>> {
        if self.amount == 0 || self.delivered {
            None
        } else if self.receipt.is_none() {
            Some(vec![Step::Commit])
        } else if self.lost {
            Some(vec![Step::Retry])
        } else {
            Some(vec![Step::Deliver, Step::LoseReply])
        }
    }

    fn step(&mut self, step: Step) -> Result<(), Self::Failure> {
        match step {
            Step::Commit => {
                self.save();
            }
            Step::Deliver => self.delivered = true,
            Step::LoseReply => self.lost = true,
            Step::Retry => {
                self.retried = true;
                let receipt = self.save();
                if receipt != self.amount || self.paid != u64::from(self.amount) {
                    return Err("retry changed the refund");
                }
                self.delivered = true;
            }
        }
        Ok(())
    }
}

fn input_labels(&amount: &u32) -> [&'static str; 1] {
    [if amount > 0 { "eligible" } else { "zero" }]
}

fn measure(batch: &Batch<'_, u32>, requirements: &[Requirement]) -> Result<Report, Error> {
    let mut counts = Distribution::new(Mode::Observed, requirements)?;
    let run = batch.run(|plan| {
        counts.observe(Unit::Input, Phase::Explore, input_labels(plan.input));
        let mut steps = 0;
        let search = schedule::explore_bounded(
            plan.seed,
            plan.limits,
            || Refund::new(*plan.input),
            |refund, path| {
                steps += path.trace.len();
                if matches!(path.outcome, Outcome::Complete | Outcome::Failed(_)) {
                    counts.observe(Unit::Path, Phase::Explore, refund.labels());
                }
            },
        );
        Ok(Execution::from_search(search, steps, |path| path))
    });
    counts.finish_search(&run)
}

fn main() -> Result<(), Error> {
    let batch = Cases::fixed([0, 100, 200]).seed(42).prepare();
    let input = Requirement::input("eligible", 2).fraction(2, 3);
    let generated = classify(&batch, std::slice::from_ref(&input), input_labels)?;
    assert!(generated.passed());

    let rules = [
        input,
        Requirement::path("condition_unreached", 1),
        Requirement::path("lost_after_commit", 2),
        Requirement::path("retry", 2).fraction(2, 5),
    ];
    let report = measure(&batch, &rules)?;
    print!("{}", report.text());
    assert!(report.passed());
    assert_eq!((report.inputs, report.paths), (3, 5));
    assert_eq!(report, measure(&batch, &rules)?);
    Ok(())
}
