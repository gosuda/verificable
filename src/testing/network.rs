//! Bounded, in-memory message and timer tests using [`schedule`].
//! All time is virtual. No OS sockets, TCP behavior or proof is implied.
//!
//! A fresh [`Simulation`] starts at tick zero. In each callback a [`Protocol`]
//! may send several messages. Their fault choices run in send order before
//! dispatching another event. The clock jumps to the next deadline and the
//! scheduler chooses among **all** events tied there, including new arrivals.
//! Even after a client succeeds, pending duplicates and late replies run.
//!
//! Use [`schedule::explore`] or [`schedule::explore_with`] with a fresh model
//! per path. Check both `search.exhaustive()` and `search.failures`. A larger
//! search includes samples and does not establish all orders. Use
//! [`schedule::explore_seeded`] to choose the sample seed and [`schedule::run`]
//! for one path. [`schedule::replay`] consumes the recorded decisions without
//! a seed. Compare the outcome and application state as well as the trace.
//! Callbacks must be deterministic and return. The step budget cannot stop
//! user code inside a callback.
//!
//! This receiver counts arrivals until tick three. The default faults
//! include loss, immediate or delayed delivery, and a duplicate.
//!
//! ```
//! use verificable::testing::{network::{Event, Network, Protocol, Simulation}, schedule};
//!
//! #[derive(Default)]
//! struct Receiver { count: usize, expired: bool }
//!
//! impl Protocol for Receiver {
//!     type Payload = ();
//!     type Failure = ();
//!     fn on_event(&mut self, e: Event<()>, net: &mut Network<()>) -> Result<(), ()> {
//!         match e {
//!             Event::Start => {
//!                 net.request(1, 2, 7, ());
//!                 net.timer(2, 7, 3);
//!             }
//!             Event::Message(_) => self.count += 1,
//!             Event::Timer { .. } => self.expired = true,
//!         }
//!         Ok(())
//!     }
//!     fn finished(&self) -> bool { self.expired }
//! }
//!
//! let mut counts = vec![];
//! let search = schedule::explore_with(
//!     || Simulation::new(Receiver::default()),
//!     |model, _| counts.push(model.protocol.count),
//! );
//! assert!(search.exhaustive() && search.failures == 0);
//! counts.sort();
//! assert_eq!(counts, [0, 1, 1, 2]);
//! ```
//!
//! [`Choice`] and [`Failure`] support [case recordings](super::cases::Failure)
//! when the payload and failure types also support Serde. Include all the
//! application state you want replay to compare in your observation.
//!
//! For a lost refund reply, retry and trace replay, run
//! `cargo run --example network` in the source checkout.

use super::schedule;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// Maximum queued messages, timers and link changes combined.
pub const MAX_PENDING: usize = 256;
/// Maximum alternatives for one send.
pub const MAX_FAULTS: usize = 16;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Direction {
    Request,
    Response,
}

/// Retries increment `attempt` starting at one. Each copy retains that
/// attempt and gets its own [`Choice::serial`]. Replies reverse the route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Message<T> {
    pub direction: Direction,
    pub from: u32,
    pub to: u32,
    pub id: u64,
    pub attempt: u64,
    pub payload: T,
}

/// Relative delays, in ticks. `Deliver(0)` is an immediate delivery.
/// `Duplicate(a, b)` schedules two independent arrivals, even when a == b.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Fault {
    Deliver(u64),
    Drop,
    Duplicate(u64, u64),
}

/// The inputs delivered to application code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Event<T> {
    Start,
    Message(Message<T>),
    Timer { node: u32, token: u64 },
}

/// Includes fault decisions and link losses that the application cannot see.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Action<T> {
    Dispatch(Event<T>),
    Send(Message<T>, Fault),
    Disconnected {
        message: Message<T>,
        in_flight: bool,
    },
    Link {
        from: u32,
        to: u32,
        up: bool,
    },
    InvalidFaults(Message<T>),
}

/// The replay identity includes time, creation order, endpoints,
/// contents and the actual action. Use small values or stable payload IDs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct Choice<T> {
    pub at: u64,
    pub serial: u64,
    pub action: Action<T>,
}

/// A protocol supplies the application logic and its independent checks.
/// `Payload` can be an enum for different request and response types.
pub trait Protocol {
    type Payload: Copy + Ord;
    type Failure;

    /// The scheduler can query the same message repeatedly. Return one
    /// outcome to force a fault or several to explore alternatives. An empty
    /// list or more than [`MAX_FAULTS`] entries fails the path. Disconnected
    /// sends are always lost.
    fn faults(&self, _: Message<Self::Payload>) -> Vec<Fault> {
        use Fault::*;
        vec![Deliver(0), Deliver(2), Drop, Duplicate(0, 1)]
    }

    /// Return an error to report a contract violation at this event.
    fn on_event(
        &mut self,
        event: Event<Self::Payload>,
        net: &mut Network<Self::Payload>,
    ) -> Result<(), Self::Failure>;

    /// Consulted only when the queue drains. False means [`schedule::Outcome::Blocked`].
    fn finished(&self) -> bool;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum NetworkError {
    TimeOverflow,
    CounterOverflow,
    QueueFull,
    InvalidFaults,
    InvalidResponse,
    InvalidChoice,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Failure<E> {
    Protocol(E),
    Network(NetworkError),
}

/// Effects requested in a callback. Invalid operations, queue exhaustion
/// and arithmetic overflow fail the step even if the callback returns Ok.
pub struct Network<T> {
    now: u64,
    serial: u64,
    pending: Vec<Choice<T>>,
    outbox: VecDeque<(u64, Message<T>)>,
    down: BTreeSet<(u32, u32)>,
    attempts: BTreeMap<(u32, u32, u64), u64>,
    error: Option<NetworkError>,
}

impl<T> Network<T> {
    pub fn now(&self) -> u64 {
        self.now
    }

    fn reserve(&mut self) -> Option<u64> {
        if self.error.is_some() {
            return None;
        }
        if self.pending.len() + self.outbox.len() >= MAX_PENDING {
            self.error = Some(NetworkError::QueueFull);
            return None;
        }
        let Some(serial) = self.serial.checked_add(1) else {
            self.error = Some(NetworkError::CounterOverflow);
            return None;
        };
        self.serial = serial;
        Some(serial)
    }

    fn enqueue(&mut self, delay: u64, action: Action<T>) {
        if let Some(serial) = self.reserve() {
            if let Some(at) = self.now.checked_add(delay) {
                self.pending.push(Choice { at, serial, action });
            } else {
                self.error = Some(NetworkError::TimeOverflow);
            }
        }
    }

    /// Send or retry a logical request identified by `(from, to, id)`.
    /// Every call sends again, regardless of earlier outcomes.
    pub fn request(&mut self, from: u32, to: u32, id: u64, payload: T) {
        if let Some(serial) = self.reserve() {
            let previous = self.attempts.entry((from, to, id)).or_default();
            let Some(attempt) = previous.checked_add(1) else {
                self.error = Some(NetworkError::CounterOverflow);
                return;
            };
            *previous = attempt;
            let message = Message {
                direction: Direction::Request,
                from,
                to,
                id,
                attempt,
                payload,
            };
            self.outbox.push_back((serial, message));
        }
    }

    /// Reply to a request, preserving its logical ID and attempt.
    pub fn respond(&mut self, request: Message<T>, payload: T) {
        if request.direction != Direction::Request {
            self.error.get_or_insert(NetworkError::InvalidResponse);
        } else if let Some(serial) = self.reserve() {
            let reply = Message {
                direction: Direction::Response,
                from: request.to,
                to: request.from,
                payload,
                ..request
            };
            self.outbox.push_back((serial, reply));
        }
    }

    /// Schedule a one-shot timer after `delay` ticks. The protocol decides
    /// whether to retry or ignore a stale timeout.
    pub fn timer(&mut self, node: u32, token: u64, delay: u64) {
        self.enqueue(delay, Action::Dispatch(Event::Timer { node, token }));
    }

    /// Change a directed link after `delay` ticks. Links start up. Messages
    /// sent or due while down are lost. A temporary outage entirely between
    /// send and arrival does not drop an in-flight message.
    pub fn link(&mut self, from: u32, to: u32, up: bool, delay: u64) {
        self.enqueue(delay, Action::Link { from, to, up });
    }

    fn disconnected(&self, m: &Message<T>) -> bool {
        self.down.contains(&(m.from, m.to))
    }
}

/// A [`schedule::Model`] containing the application and its virtual network.
pub struct Simulation<P: Protocol> {
    pub protocol: P,
    net: Network<P::Payload>,
}

impl<P: Protocol> Simulation<P> {
    /// Start at tick zero with every directed link up.
    pub fn new(protocol: P) -> Self {
        let net = Network {
            now: 0,
            serial: 0,
            pending: vec![Choice {
                at: 0,
                serial: 0,
                action: Action::Dispatch(Event::Start),
            }],
            outbox: VecDeque::new(),
            down: BTreeSet::new(),
            attempts: BTreeMap::new(),
            error: None,
        };
        Self { protocol, net }
    }

    pub fn now(&self) -> u64 {
        self.net.now
    }
}

impl<P: Protocol> schedule::Model for Simulation<P> {
    type Id = Choice<P::Payload>;
    type Failure = Failure<P::Failure>;

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        let net = &self.net;
        if let Some(&(serial, message)) = net.outbox.front() {
            let choice = |action| Choice {
                at: net.now,
                serial,
                action,
            };
            if net.disconnected(&message) {
                return Some(vec![choice(Action::Disconnected {
                    message,
                    in_flight: false,
                })]);
            }
            let faults = self.protocol.faults(message);
            if !(1..=MAX_FAULTS).contains(&faults.len()) {
                return Some(vec![choice(Action::InvalidFaults(message))]);
            }
            return Some(
                faults
                    .into_iter()
                    .map(|f| choice(Action::Send(message, f)))
                    .collect(),
            );
        }
        let Some(next) = net.pending.iter().map(|item| item.at).min() else {
            return (!self.protocol.finished()).then(Vec::new);
        };
        Some(
            net.pending
                .iter()
                .copied()
                .filter(|item| item.at == next)
                .map(|mut item| {
                    if let Action::Dispatch(Event::Message(message)) = item.action
                        && net.disconnected(&message)
                    {
                        item.action = Action::Disconnected {
                            message,
                            in_flight: true,
                        };
                    }
                    item
                })
                .collect(),
        )
    }

    fn step(&mut self, id: Self::Id) -> Result<(), Self::Failure> {
        if !self.runnable().is_some_and(|choices| choices.contains(&id)) {
            return Err(Failure::Network(NetworkError::InvalidChoice));
        }
        let net = &mut self.net;
        if net.outbox.pop_front().is_none() {
            let index = net
                .pending
                .iter()
                .position(|p| p.serial == id.serial)
                .ok_or(Failure::Network(NetworkError::InvalidChoice))?;
            net.pending.swap_remove(index);
        }
        net.now = id.at;
        let mut result = Ok(());
        match id.action {
            Action::Dispatch(event) => {
                result = self
                    .protocol
                    .on_event(event, net)
                    .map_err(Failure::Protocol);
            }
            Action::Send(message, fault) => {
                let arrival = Action::Dispatch(Event::Message(message));
                match fault {
                    Fault::Deliver(delay) => net.enqueue(delay, arrival),
                    Fault::Drop => {}
                    Fault::Duplicate(first, second) => {
                        net.enqueue(first, arrival);
                        net.enqueue(second, arrival);
                    }
                }
            }
            Action::Disconnected { .. } => {}
            Action::Link { from, to, up } => {
                if up {
                    net.down.remove(&(from, to));
                } else {
                    net.down.insert((from, to));
                }
            }
            Action::InvalidFaults(_) => return Err(Failure::Network(NetworkError::InvalidFaults)),
        }
        if let Some(error) = net.error {
            return Err(Failure::Network(error));
        }
        result
    }
}
