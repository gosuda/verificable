// Compare the runner with all short words of an independently specified
// alphabet. A two-item shelf can restock or sell. Each request commits or
// cancels. A faulty sale from a full shelf records two items sold.
use std::collections::BTreeSet;
use verificable::testing::{
    cases::Generator,
    scenario::{Step, Stop},
    schedule::Decision,
    stateful::{self, Command, Error, Limits, Machine, Status},
};

#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Request {
    Restock,
    Sell,
}

use Request::*;

#[derive(Default)]
struct Shelf {
    pending: Option<Request>,
    stock: u8,
    received: u8,
    sold: u8,
}

impl Machine for Shelf {
    type Rule = Request;
    type Input = ();
    type Task = bool;
    type Observation = (Option<Request>, u8, u8, u8);
    type Failure = &'static str;

    fn enabled(&self) -> Vec<Request> {
        let mut enabled = Vec::new();
        if self.stock < 2 {
            enabled.push(Restock);
        }
        if self.stock > 0 {
            enabled.push(Sell);
        }
        enabled
    }

    fn draw(&self, _: Request, _: &mut Generator) -> Result<(), Error> {
        Ok(())
    }

    fn apply(&mut self, _: usize, rule: Request, _: &()) -> Result<(), Error> {
        self.pending = Some(rule);
        Ok(())
    }

    fn runnable(&self) -> Option<Vec<bool>> {
        self.pending.map(|_| vec![true, false, true])
    }

    fn step(&mut self, commit: bool) -> Result<(), Error> {
        let request = self.pending.take().unwrap();
        if commit {
            match request {
                Restock => {
                    self.stock += 1;
                    self.received += 1;
                }
                Sell => {
                    self.sold += self.stock; // Should add only one.
                    self.stock -= 1;
                }
            }
        }
        Ok(())
    }

    fn observe(&self) -> Self::Observation {
        (self.pending, self.stock, self.received, self.sold)
    }

    fn invariant(&self) -> Result<(), Self::Failure> {
        if self.stock + self.sold != self.received {
            return Err("unbalanced");
        }
        Ok(())
    }
}

#[derive(Debug, Eq, PartialEq)]
enum Expected {
    Checked(u8),
    Invalid,
    Unbalanced,
    Trailing,
}

// 0 and 1 cancel or commit a restock. 2 and 3 cancel or commit a sale.
// The oracle only tracks the count and which symbol can follow it.
fn oracle(word: &[u8]) -> Expected {
    let mut count = 0;
    for (index, &symbol) in word.iter().enumerate() {
        match (count, symbol) {
            (0, 2 | 3) | (2, 0 | 1) => return Expected::Invalid,
            (2, 3) if index + 1 == word.len() => return Expected::Unbalanced,
            (2, 3) => return Expected::Trailing,
            (_, 1) => count += 1,
            (_, 3) => count -= 1,
            _ => {}
        }
    }
    Expected::Checked(count)
}

#[test]
fn all_340_words_through_length_four_and_the_exact_set_of_generated_paths() {
    let mut counts = [0; 4];
    let mut expected = BTreeSet::new();
    for len in 1..=4 {
        for bits in 0..4_u32.pow(len) {
            let word = (0..len)
                .map(|i| ((bits >> (2 * i)) & 3) as u8)
                .collect::<Vec<_>>();
            let commands = Step::numbered(word.iter().map(|&symbol| Command {
                rule: if symbol < 2 { Restock } else { Sell },
                input: (),
            }));
            let schedules = word
                .iter()
                .map(|symbol| {
                    vec![Decision {
                        runnable: vec![false, true],
                        chosen: symbol & 1 != 0,
                    }]
                })
                .collect::<Vec<_>>();
            let actual = stateful::execute(Shelf::default(), &commands, &schedules);
            match oracle(&word) {
                Expected::Invalid => {
                    assert!(matches!(actual, Err(Error::Invalid(_))), "{word:?}");
                    counts[0] += 1;
                }
                Expected::Trailing => {
                    assert_eq!(actual.unwrap_err(), Error::Trailing);
                    counts[1] += 1;
                }
                Expected::Checked(stock) => {
                    let run = actual.unwrap();
                    assert_eq!(run.status, Status::Sampled);
                    assert_eq!(run.observations.last().unwrap().1, stock);
                    if len == 4 {
                        expected.insert(word);
                    }
                    counts[2] += 1;
                }
                Expected::Unbalanced => {
                    let run = actual.unwrap();
                    assert_eq!(run.status, Status::Failed("unbalanced"));
                    stateful::replay(Shelf::default(), &commands, &run).unwrap();
                    let result = stateful::minimize(&run, 50, Shelf::default).unwrap();
                    assert_eq!(result.stop, Stop::LocalMinimum);
                    let shrunk = result.recording;
                    assert_eq!(shrunk.commands.len(), 3);
                    assert_eq!(shrunk.decisions(), 3);
                    assert!(shrunk.schedules.iter().all(|trace| trace[0].chosen));
                    expected.insert(word);
                    counts[3] += 1;
                }
            }
        }
    }
    assert_eq!(counts, [260, 4, 71, 5]);
    assert_eq!(expected.len(), 51); // 46 complete words plus 5 failing prefixes.

    let limits = Limits {
        commands: 4,
        steps: 4,
    };
    let mut generated = BTreeSet::new();
    for seed in 0..2048 {
        let run = stateful::run(seed, limits, Shelf::default()).unwrap();
        let word = run
            .commands
            .iter()
            .zip(&run.schedules)
            .map(|(step, trace)| {
                2 * u8::from(step.operation.rule == Sell) + u8::from(trace[0].chosen)
            })
            .collect::<Vec<_>>();
        assert_eq!(run.observations.len(), 1 + word.len() * 2);
        assert_eq!(
            run.status == Status::Failed("unbalanced"),
            oracle(&word) == Expected::Unbalanced
        );
        generated.insert(word);
    }
    assert_eq!(generated, expected);
}
