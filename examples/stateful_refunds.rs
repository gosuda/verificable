// Run with `cargo run --locked --example stateful_refunds`.
//
// Each payment can be refunded once for 100 cents. The client can lose a
// successful reply, then retry the same payment ID. At restart, a pending
// receipt flush races the crash. The fix commits the local credit and its
// receipt together. This model makes no claim about an external bank.

use std::collections::{BTreeMap, BTreeSet};
use verificable::testing::{
    cases::Generator,
    scenario::Stop,
    stateful::{self, Bundle, Error, Limits, Machine, Status},
};

const SEED: u64 = 1;
const CENTS: u32 = 100;
const PAYMENTS: usize = 8;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Rule {
    Pay,
    Refund,
    Deliver,
    LoseReply,
    Restart,
    Retry,
}

use Rule::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
enum Task {
    Flush,
    ReadBalance,
    Crash,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
struct State {
    payments: BTreeSet<usize>,
    refundable: Bundle<usize>,
    replies: Bundle<usize>,
    lost: Bundle<usize>,
    credits: BTreeMap<usize, u32>,
    volatile: BTreeSet<usize>,
    durable: BTreeSet<usize>,
    pending: BTreeSet<Task>,
    last_balance: Option<u32>,
}

#[derive(Default)]
struct Refunds {
    state: State,
    atomic: bool,
}

impl Refunds {
    fn fixed() -> Self {
        Self {
            atomic: true,
            ..Self::default()
        }
    }

    fn refund(&mut self, payment: usize) {
        let state = &mut self.state;
        if state.volatile.contains(&payment) || state.durable.contains(&payment) {
            return;
        }
        *state.credits.entry(payment).or_default() += CENTS;
        state.volatile.insert(payment);
        if self.atomic {
            state.durable.insert(payment);
        }
    }
}

impl Machine for Refunds {
    type Rule = Rule;
    // Pay draws a new business key. Other rules refer to the step that
    // produced a payment, a response or a lost response.
    type Input = usize;
    type Task = Task;
    type Observation = State;
    type Failure = &'static str;

    fn enabled(&self) -> Vec<Rule> {
        let state = &self.state;
        let mut rules = Vec::new();
        if state.payments.len() < PAYMENTS {
            rules.push(Pay);
        }
        if !state.refundable.is_empty() {
            rules.push(Refund);
        }
        if !state.replies.is_empty() {
            rules.extend([Deliver, LoseReply]);
        }
        if !state.lost.is_empty() {
            rules.push(Retry);
            if !state.volatile.is_empty() {
                rules.push(Restart);
            }
        }
        rules
    }

    fn draw(&self, rule: Rule, g: &mut Generator) -> Result<usize, Error> {
        let state = &self.state;
        match rule {
            Pay => {
                let rank = g.number((PAYMENTS - state.payments.len() - 1) as u64) as usize;
                (1..=PAYMENTS)
                    .filter(|id| !state.payments.contains(id))
                    .nth(rank)
            }
            Refund => state.refundable.draw(g),
            Deliver | LoseReply => state.replies.draw(g),
            Restart | Retry => state.lost.draw(g),
        }
        .ok_or_else(|| Error::User("enabled rule had no input".into()))
    }

    fn precondition(&self, rule: Rule, &input: &usize) -> Result<Vec<usize>, Error> {
        let state = &self.state;
        match rule {
            Pay => {
                if !(1..=PAYMENTS).contains(&input) || state.payments.contains(&input) {
                    return Err(Error::Invalid("expected a new payment ID".into()));
                }
                return Ok(vec![]);
            }
            Refund => state.refundable.get(input)?,
            Deliver | LoseReply => state.replies.get(input)?,
            Restart | Retry => state.lost.get(input)?,
        };
        Ok(vec![input])
    }

    fn apply(&mut self, id: usize, rule: Rule, &input: &usize) -> Result<(), Error> {
        let state = &mut self.state;
        match rule {
            Pay => {
                state.payments.insert(input);
                state.refundable.insert(id, input)?;
            }
            Refund => {
                let payment = state.refundable.take(input)?;
                self.refund(payment);
                self.state.replies.insert(id, payment)?;
            }
            Deliver => {
                state.replies.take(input)?;
            }
            LoseReply => {
                let payment = state.replies.take(input)?;
                state.lost.insert(id, payment)?;
            }
            Restart => {
                state
                    .pending
                    .extend([Task::Flush, Task::ReadBalance, Task::Crash]);
            }
            Retry => {
                let payment = state.lost.take(input)?;
                self.refund(payment);
            }
        }
        Ok(())
    }

    fn runnable(&self) -> Option<Vec<Task>> {
        let tasks = &self.state.pending;
        (!tasks.is_empty()).then(|| tasks.iter().copied().collect())
    }

    fn step(&mut self, task: Task) -> Result<(), Error> {
        let state = &mut self.state;
        state.pending.remove(&task);
        match task {
            Task::Flush => state.durable.extend(&state.volatile),
            Task::ReadBalance => state.last_balance = Some(state.credits.values().sum()),
            Task::Crash => {
                state.volatile.clear();
                state.pending.clear();
            }
        }
        Ok(())
    }

    fn observe(&self) -> State {
        self.state.clone()
    }

    fn invariant(&self) -> Result<(), Self::Failure> {
        let state = &self.state;
        if state.credits.values().any(|&paid| paid > CENTS) {
            return Err("duplicate payout");
        }
        // Removing the payment from the refundable set creates one obligation.
        // A missing payment or an unpaid refund must also fail this check.
        let mut expected = state.payments.clone();
        for (_, payment) in state.refundable.iter() {
            expected.remove(payment);
        }
        if expected.len() != state.credits.len()
            || expected
                .iter()
                .any(|id| state.credits.get(id) != Some(&CENTS))
        {
            return Err("wrong credits");
        }
        Ok(())
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let original = stateful::run(SEED, Limits::default(), Refunds::default())?;
    assert_eq!(original.status, Status::Failed("duplicate payout"));
    let report = stateful::minimize(&original, 200, Refunds::default)?;
    assert_eq!(report.stop, Stop::LocalMinimum);
    let reduced = &report.recording;
    stateful::replay(Refunds::default(), &reduced.commands, reduced)?;

    let fixed = stateful::execute(Refunds::fixed(), &reduced.commands, &reduced.schedules)?;
    let broken = reduced.observations.last().unwrap();
    let repaired = fixed.observations.last().unwrap();
    let payment = reduced.commands[0].operation.input;
    assert_eq!(broken.credits[&payment], 2 * CENTS);
    assert_eq!(repaired.credits[&payment], CENTS);
    assert_eq!(fixed.status, Status::Sampled);
    println!(
        "seed={SEED} commands={}->{} decisions={}->{} attempts={} accepted={} replays={} stop={:?}",
        original.commands.len(),
        reduced.commands.len(),
        original.decisions(),
        reduced.decisions(),
        report.attempts,
        report.accepted,
        report.replays,
        report.stop,
    );
    for (step, trace) in reduced.commands.iter().zip(&reduced.schedules) {
        println!(
            "step={} {:?} input={} requires={:?} schedule={trace:?}",
            step.id, step.operation.rule, step.operation.input, step.requires
        );
    }
    println!(
        "payment={payment} paid={} fixed={} cents",
        broken.credits[&payment], repaired.credits[&payment]
    );
    Ok(())
}
