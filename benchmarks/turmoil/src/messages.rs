use super::{DELAY, Ledger, NO_RECEIPT, REQUEST, RETRY, Scope};
use verificable::testing::network::{
    Direction, Event, Fault, Message, Network, Protocol, Simulation,
};

pub struct Refund {
    ledger: Ledger,
    scope: Scope,
    receipt: Option<u8>,
}

pub fn start(scope: Scope, broken: bool) -> Simulation<Refund> {
    Simulation::new(Refund {
        ledger: Ledger::new(broken),
        scope,
        receipt: None,
    })
}

impl Refund {
    #[cfg(test)]
    pub fn balance(&self) -> u8 {
        self.ledger.balance
    }
}

impl Protocol for Refund {
    type Payload = u8;
    type Failure = &'static str;

    fn faults(&self, message: Message<u8>) -> Vec<Fault> {
        // The TCP pump makes one pass per tick. A normal hop takes one tick.
        if self.scope == Scope::EverySend
            || (message.direction == Direction::Response && message.attempt == 1)
        {
            vec![Fault::Deliver(1), Fault::Deliver(1 + DELAY), Fault::Drop]
        } else {
            vec![Fault::Deliver(1)]
        }
    }

    fn on_event(&mut self, event: Event<u8>, net: &mut Network<u8>) -> Result<(), Self::Failure> {
        match event {
            Event::Start => {
                net.request(1, 2, REQUEST[0].into(), REQUEST[1]);
                net.timer(1, 1, RETRY);
            }
            Event::Timer { .. } if self.receipt.is_some() => {}
            Event::Timer { token: 1, .. } => {
                net.request(1, 2, REQUEST[0].into(), REQUEST[1]);
                net.timer(1, 2, RETRY);
            }
            Event::Timer { .. } => return Err(NO_RECEIPT),
            Event::Message(m) if m.direction == Direction::Request => {
                let id = u8::try_from(m.id).map_err(|_| "wrong id")?;
                let balance = self.ledger.apply([id, m.payload])?;
                net.respond(m, balance);
            }
            Event::Message(m) => {
                if m.payload != 70 {
                    return Err("unexpected receipt");
                }
                self.receipt = Some(m.payload);
            }
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        self.receipt == Some(70)
    }
}
