use super::hosts;
use crate::testing::cases::Interruption;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    future::Future,
    rc::Rc,
    time::{Duration, UNIX_EPOCH},
};

/// One seeded network per input for `dst_test!(name, turmoil, ...)`.
///
/// Use [`hosts::net`] for sockets and Tokio timers for virtual time. Each
/// tick advances the hosts by one millisecond. The scenario's step limit
/// caps ticks. Real I/O and detached tasks can escape this bound.
///
/// ```
/// use verificable::testing::{cases::Cases, dst::tokio, turmoil::hosts::net};
/// use tokio::io::{AsyncReadExt, AsyncWriteExt};
///
/// verificable::dst_test!(echo, turmoil, Cases::fixed([7u8]), |world, n| {
///     world.host("store", || async {
///         let listener = net::TcpListener::bind("0.0.0.0:8181").await?;
///         let (mut stream, _) = listener.accept().await?;
///         let byte = stream.read_u8().await?;
///         stream.write_u8(byte).await?;
///         Ok(())
///     });
///     world.client("buyer", async move {
///         let mut socket = net::TcpStream::connect("store:8181").await?;
///         socket.write_u8(n).await?;
///         assert_eq!(socket.read_u8().await?, n);
///         Ok(())
///     });
/// });
/// ```
pub struct World {
    sim: hosts::Sim<'static>,
    clients: usize,
    completed: Rc<Cell<usize>>,
    servers: BTreeSet<String>,
    events: BTreeMap<usize, Vec<Event>>,
}

enum Event {
    Crash(String),
    Bounce(String),
}

impl World {
    pub(crate) fn new(seed: u64) -> Self {
        Self {
            sim: hosts::Builder::new()
                .epoch(UNIX_EPOCH)
                .rng_seed(seed)
                .tick_duration(Duration::from_millis(1))
                .min_message_latency(Duration::from_millis(1))
                .max_message_latency(Duration::from_millis(3))
                .simulation_duration(Duration::MAX)
                .build(),
            clients: 0,
            completed: Rc::default(),
            servers: BTreeSet::new(),
            events: BTreeMap::new(),
        }
    }

    /// Start a server. The factory runs again after a restart.
    pub fn host<F>(&mut self, name: &str, start: impl Fn() -> F + 'static)
    where
        F: Future<Output = hosts::Result> + 'static,
    {
        self.sim.host(name, start);
        self.servers.insert(name.into());
    }

    /// Register a check. Every client must return successfully.
    pub fn client(&mut self, name: &str, check: impl Future<Output = hosts::Result> + 'static) {
        let completed = self.completed.clone();
        self.sim.client(name, async move {
            check.await?;
            completed.set(completed.get() + 1);
            Ok(())
        });
        self.clients += 1;
    }

    /// Crash a registered server after `down` ticks and restart it after
    /// `up` ticks from the start. An early client exit leaves an incomplete
    /// test if any requested event has yet to run.
    pub fn restart(&mut self, name: &str, down: usize, up: usize) {
        assert!(self.servers.contains(name), "register the server first");
        assert!(down < up, "restart must follow the crash");
        self.events
            .entry(down)
            .or_default()
            .push(Event::Crash(name.into()));
        self.events
            .entry(up)
            .or_default()
            .push(Event::Bounce(name.into()));
    }

    pub(crate) fn drive(&mut self, ticks: usize) -> hosts::Result<Option<Interruption>> {
        if self.clients == 0 {
            return Ok(Some(Interruption::Blocked));
        }
        for tick in 0..ticks {
            if let Some(events) = self.events.remove(&tick) {
                for event in events {
                    match event {
                        Event::Crash(name) => self.sim.crash(name.as_str()),
                        Event::Bounce(name) => self.sim.bounce(name.as_str()),
                    }
                }
            }
            if self.sim.step()? {
                let complete = self.completed.get() == self.clients && self.events.is_empty();
                return Ok((!complete).then_some(Interruption::External));
            }
        }
        Ok(Some(Interruption::StepLimit))
    }
}
