//! Run with `cargo run --example network`.
//! Lose the first refund reply and retry the same request after five ticks.

use std::collections::BTreeSet;
use verificable::testing::{
    network::{Direction, Event, Fault, Message, Network, Protocol, Simulation},
    schedule::{self, Outcome, Seed},
};

struct Refund {
    balance: u32,
    applied: BTreeSet<u64>,
    receipt: Option<u32>,
}

impl Protocol for Refund {
    type Payload = u32;
    type Failure = &'static str;

    fn faults(&self, m: Message<u32>) -> Vec<Fault> {
        if m.direction == Direction::Response && m.attempt == 1 {
            vec![Fault::Drop]
        } else {
            vec![Fault::Deliver(0)]
        }
    }

    fn on_event(&mut self, event: Event<u32>, net: &mut Network<u32>) -> Result<(), Self::Failure> {
        match event {
            Event::Start => {
                net.request(1, 2, 7, 30);
                net.timer(1, 7, 5);
            }
            Event::Timer { node, token } => {
                if self.receipt.is_none() {
                    net.request(node, 2, token, 30);
                }
            }
            Event::Message(m) if m.direction == Direction::Request => {
                if self.applied.insert(m.id) {
                    self.balance -= m.payload;
                }
                if self.balance != 70 {
                    return Err("refund debited twice");
                }
                net.respond(m, self.balance);
            }
            Event::Message(m) => self.receipt = Some(m.payload),
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        self.receipt.is_some()
    }
}

fn main() {
    let start = || {
        Simulation::new(Refund {
            balance: 100,
            applied: BTreeSet::new(),
            receipt: None,
        })
    };
    let mut model = start();
    let path = schedule::run(&mut model, Seed::default(), 32);
    for step in &path.trace {
        println!("tick {}  {:?}", step.chosen.at, step.chosen.action);
    }
    assert_eq!(path.outcome, Outcome::Complete);
    assert_eq!(model.protocol.receipt, Some(70));
    let mut fresh = start();
    let replay = schedule::replay(&mut fresh, &path.trace);
    assert_eq!(replay.seed, None);
    assert_eq!(replay.trace, path.trace);
    assert_eq!(replay.outcome, path.outcome);
    assert_eq!(fresh.protocol.receipt, Some(70));
    println!(
        "seed={} replayed {} decisions at tick {} with balance {}",
        path.seed.unwrap(),
        replay.trace.len(),
        fresh.now(),
        fresh.protocol.balance
    );
}
