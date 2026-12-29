mod limits;
mod recording;
mod seeded;

use verificable::testing::{
    network::{
        Action,
        Direction::{Request, Response},
        Event, Failure,
        Fault::{self, Deliver, Drop, Duplicate},
        Message, Network, Protocol, Simulation,
    },
    schedule::{self, Outcome, Seed},
};

const CLIENT: u32 = 1;
const SERVER: u32 = 2;
const A: u64 = 7;
const B: u64 = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    LostRequest,
    LostReply,
    TimerTie,
    LateReply,
    Partition,
    TwoRefunds,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Design {
    Idempotent,
    PerDelivery,
    HighestId,
}

use Design::*;

struct Refunds {
    scenario: Scenario,
    design: Design,
    balance: u32,
    applied: Vec<u64>,
    requests: Vec<(u64, u64, u64)>,
    replies: Vec<(u64, u64, u64)>,
    timeouts: Vec<u64>,
}

fn refunds(scenario: Scenario, design: Design) -> Simulation<Refunds> {
    Simulation::new(Refunds {
        scenario,
        design,
        balance: 100,
        applied: vec![],
        requests: vec![],
        replies: vec![],
        timeouts: vec![],
    })
}

impl Refunds {
    fn charge(&mut self, m: Message<u32>) {
        let apply = match self.design {
            Idempotent => !self.applied.contains(&m.id),
            PerDelivery => true,
            HighestId => self.applied.last().is_none_or(|&last| m.id > last),
        };
        if apply {
            self.balance -= m.payload;
            self.applied.push(m.id);
        }
    }

    fn check_balance(&self) -> Result<(), &'static str> {
        let received = |id| self.requests.iter().any(|r| r.0 == id);
        let expected = match (received(A), received(B)) {
            (true, true) => 50,
            (true, false) => 70,
            (false, true) => 80,
            (false, false) => 100,
        };
        match self.balance.cmp(&expected) {
            std::cmp::Ordering::Equal => Ok(()),
            std::cmp::Ordering::Less => Err("double debit"),
            std::cmp::Ordering::Greater => Err("missing debit"),
        }
    }
}

impl Protocol for Refunds {
    type Payload = u32;
    type Failure = &'static str;

    fn faults(&self, m: Message<u32>) -> Vec<Fault> {
        match (self.scenario, m.direction, m.id, m.attempt) {
            (Scenario::LostRequest, Request, A, 1) | (Scenario::LostReply, Response, A, 1) => {
                vec![Drop]
            }
            (Scenario::TimerTie, Response, A, 1) => vec![Deliver(5)],
            (Scenario::LateReply, Response, A, 1) => vec![Deliver(9)],
            (Scenario::Partition, Response, A, 1) => vec![Deliver(2)],
            (Scenario::TwoRefunds, Request, A, _) => vec![Duplicate(0, 0)],
            _ => vec![Deliver(0)],
        }
    }

    fn on_event(&mut self, event: Event<u32>, net: &mut Network<u32>) -> Result<(), Self::Failure> {
        match event {
            Event::Start => {
                net.request(CLIENT, SERVER, A, 30);
                if self.scenario == Scenario::TwoRefunds {
                    net.request(CLIENT, SERVER, B, 20);
                } else {
                    net.timer(CLIENT, A, 5);
                }
                if self.scenario == Scenario::Partition {
                    net.link(SERVER, CLIENT, false, 1);
                    net.link(SERVER, CLIENT, true, 4);
                }
            }
            Event::Timer {
                node: CLIENT,
                token: A,
            } if self.replies.is_empty() => {
                self.timeouts.push(net.now());
                net.request(CLIENT, SERVER, A, 30);
            }
            Event::Message(m) if m.direction == Request => {
                assert_eq!((m.from, m.to), (CLIENT, SERVER));
                self.requests.push((m.id, m.attempt, net.now()));
                self.charge(m);
                self.check_balance()?;
                net.respond(m, m.payload);
            }
            Event::Message(m) => {
                assert_eq!((m.from, m.to), (SERVER, CLIENT));
                self.replies.push((m.id, m.attempt, net.now()));
            }
            Event::Timer { .. } => {}
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        self.replies.iter().any(|r| r.0 == A)
            && (self.scenario != Scenario::TwoRefunds || self.replies.iter().any(|r| r.0 == B))
    }
}

#[test]
fn lost_reply_retries_one_logical_refund_and_exposes_double_debit() {
    for design in [Idempotent, PerDelivery] {
        let mut model = refunds(Scenario::LostReply, design);
        let record = schedule::run(&mut model, Seed::default(), 32);
        assert_eq!(record.seed, Some(0));
        let app = &model.protocol;
        assert_eq!(app.requests, [(A, 1, 0), (A, 2, 5)]);
        assert_eq!(app.timeouts, [5]);
        let dropped = record
            .trace
            .iter()
            .filter_map(|d| match d.chosen.action {
                Action::Send(m, Drop) => Some((m.direction, m.id, m.attempt, d.chosen.at)),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(dropped, [(Response, A, 1, 0)]);
        if design == Idempotent {
            assert_eq!(record.outcome, Outcome::Complete);
            assert_eq!(app.balance, 70);
            assert_eq!(app.replies, [(A, 2, 5)]);
        } else {
            assert_eq!(
                record.outcome,
                Outcome::Failed(Failure::Protocol("double debit"))
            );
            assert_eq!(app.balance, 40);
            assert!(app.replies.is_empty());
        }
        let mut replay = refunds(Scenario::LostReply, design);
        let again = schedule::replay(&mut replay, &record.trace);
        assert_eq!(again.seed, None);
        assert_eq!(again.trace, record.trace);
        assert_eq!(again.outcome, record.outcome);
        assert_eq!(replay.protocol.balance, app.balance);
    }
}

#[test]
fn a_late_original_reply_is_delivered_even_after_the_retry_succeeds() {
    let mut model = refunds(Scenario::LateReply, Idempotent);
    assert_eq!(schedule::run(&mut model, 0, 32).outcome, Outcome::Complete);
    assert_eq!(model.protocol.balance, 70);
    assert_eq!(model.protocol.replies, [(A, 2, 5), (A, 1, 9)]);
}

#[test]
fn in_flight_response_is_lost_while_disconnected_then_retry_succeeds() {
    let mut model = refunds(Scenario::Partition, Idempotent);
    let run = schedule::run(&mut model, 0, 32);
    assert_eq!(run.outcome, Outcome::Complete);
    assert!(run.trace.iter().any(|d| d.chosen.at == 2
        && matches!(d.chosen.action, Action::Disconnected { message, in_flight: true }
            if message.direction == Response && message.attempt == 1)));
    assert_eq!(model.protocol.balance, 70);
    assert_eq!(model.protocol.replies, [(A, 2, 5)]);
}

#[test]
fn every_order_of_a_a_b_is_legal_but_every_double_debit_fails() {
    for design in [Idempotent, PerDelivery] {
        let start = || refunds(Scenario::TwoRefunds, design);
        let mut orders = std::collections::BTreeSet::new();
        let search = schedule::explore_with(start, |model, path| {
            let app = &model.protocol;
            if design == Idempotent {
                assert_eq!(path.outcome, Outcome::Complete);
                assert_eq!(app.balance, 50);
                assert_eq!(app.replies.len(), 3);
                orders.insert(app.requests.iter().map(|r| r.0).collect::<Vec<_>>());
            } else {
                assert_eq!(
                    path.outcome,
                    Outcome::Failed(Failure::Protocol("double debit"))
                );
                assert!(matches!(app.balance, 40 | 20));
            }
        });
        assert!(search.exhaustive());
        if design == Idempotent {
            assert_eq!((search.paths, search.failures), (90, 0));
            assert_eq!(
                orders.into_iter().collect::<Vec<_>>(),
                [[A, A, B], [A, B, A], [B, A, A]]
            );
        } else {
            assert_eq!((search.paths, search.failures), (32, 32));
            let bad = search.first_failure.unwrap();
            assert_eq!(schedule::replay(&mut start(), &bad.trace), bad);
        }
    }
}

#[test]
fn reversing_distinct_ids_exposes_an_invalid_high_water_mark() {
    let start = || refunds(Scenario::TwoRefunds, HighestId);
    let found = schedule::explore_with(start, |model, path| {
        let app = &model.protocol;
        if app.requests[0].0 == B {
            assert_eq!(
                path.outcome,
                Outcome::Failed(Failure::Protocol("missing debit"))
            );
            assert_eq!(app.balance, 80);
        } else {
            assert_eq!(path.outcome, Outcome::Complete);
            assert_eq!(app.balance, 50);
        }
    });
    assert!(found.exhaustive());
    assert_eq!((found.paths, found.failures), (64, 4));
    let bad = found.first_failure.unwrap();
    assert_eq!(schedule::replay(&mut start(), &bad.trace), bad);
}

#[test]
fn lost_request_is_not_applied_before_timeout() {
    let mut model = refunds(Scenario::LostRequest, Idempotent);
    let run = schedule::run(&mut model, 42, 32);
    assert_eq!(run.outcome, Outcome::Complete);
    assert_eq!(model.protocol.timeouts, [5]);
    assert_eq!(model.protocol.requests, [(A, 2, 5)]);
    assert_eq!(model.protocol.balance, 70);
}

#[test]
fn exact_deadline_allows_the_reply_or_the_timeout_to_win() {
    let mut retries = 0;
    let found = schedule::explore_with(
        || refunds(Scenario::TimerTie, Idempotent),
        |model, path| {
            assert_eq!(path.outcome, Outcome::Complete);
            assert_eq!(model.now(), 5);
            let app = &model.protocol;
            assert_eq!(app.balance, 70);
            assert_eq!(app.replies.len(), 1 + app.timeouts.len());
            retries += app.timeouts.len();
        },
    );
    assert!(found.exhaustive());
    assert_eq!((found.paths, retries), (4, 3));
}
