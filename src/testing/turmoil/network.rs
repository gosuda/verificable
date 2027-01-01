//! Run [standalone sockets](super::net::shim::tokio::net) on the
//! [simulation scheduler](crate::testing::sim). Build a fresh [`Net`] inside
//! each path. Only one network can be installed on a thread at a time.
//!
//! Drive packets with [`Network::tick`] and advance time with [`sim::time`].
//! [Schedule replay](crate::testing::schedule::replay) checks explicit choices.
//! [Case replay](crate::testing::cases::Failure::replay) with [`sim::Runtime::state`]
//! also compares observed packets, alternatives, routes and delayed releases.
//! Keep rules and application code deterministic. No Tokio runtime or OS
//! sockets are involved.
//!
//! ```
//! use verificable::testing::{schedule, sim, turmoil::{net, network::Network}};
//! use net::shim::tokio::net::UdpSocket;
//! use sim::time::{Duration, sleep};
//!
//! let mut runtime = sim::Runtime::new(async {
//!     let mut net = net::Net::new();
//!     let a = net.add_host("a");
//!     let b = net.add_host("b");
//!     let mut wire = Network::enter(net);
//!     let receiver = sim::spawn(wire.on(b, async {
//!         let socket = UdpSocket::bind(("b", 9000)).await.unwrap();
//!         let mut buf = [0];
//!         socket.recv_from(&mut buf).await.unwrap();
//!         buf[0]
//!     }));
//!     wire.on(a, async {
//!         let socket = UdpSocket::bind(("a", 9000)).await.unwrap();
//!         socket.send_to(&[42], ("b", 9000)).await.unwrap();
//!     }).await;
//!     sleep(Duration::from_millis(1)).await;
//!     wire.tick(|_| [net::Verdict::Pass]).await;
//!     assert_eq!(receiver.await.unwrap(), 42);
//!     Ok(())
//! });
//! assert_eq!(schedule::run(&mut runtime, 0, 16).outcome, schedule::Outcome::Complete);
//! ```

use super::net::{EnterGuard, HostId, Net, Packet, Verdict};
use crate::testing::sim::{self, time::Instant};
use std::{
    cell::Cell,
    collections::{BTreeMap, VecDeque},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
    time::Duration,
};

/// A thread-local network with manual packet delivery on the virtual clock.
#[must_use]
pub struct Network {
    hosts: Rc<Hosts>,
    outgoing: VecDeque<Packet>,
    delayed: BTreeMap<(Instant, u64), Packet>,
    serial: u64,
}

impl Network {
    /// Install a fresh network after configuring hosts and optional rules.
    /// Panics if there are no hosts or the thread already has a network.
    pub fn enter(net: Net) -> Self {
        let first = net.host_ids().next().expect("a network needs a host");
        Self {
            hosts: Rc::new(Hosts {
                guard: net.enter(),
                current: Cell::new(first),
            }),
            outgoing: VecDeque::new(),
            delayed: BTreeMap::new(),
            serial: 0,
        }
    }

    /// Select a host for each poll and for dropping the future, including
    /// cancellation. Pass a host ID from this network. Create, use and drop
    /// sockets inside the future. Returning a live socket loses its scope.
    /// Wrap each [`sim::spawn`] separately. Child tasks do not inherit a host.
    pub fn on<F: Future>(&self, id: HostId, future: F) -> impl Future<Output = F::Output> + use<F> {
        OnHost {
            hosts: self.hosts.clone(),
            id,
            future: Some(Box::pin(future)),
        }
    }

    /// Release due packets, then drain all hosts once. Sleep between ticks
    /// to let tasks run and advance virtual time. TCP retransmission counts
    /// ticks. Traffic within a host bypasses routing.
    ///
    /// Return a nonempty list of alternatives per packet. Each packet gets a
    /// [`sim::Step::Choose`], even with one alternative. [`Verdict::Pass`] runs
    /// installed rules and defaults to immediate delivery. Explicit delivery
    /// or loss overrides rules. Delays expire on the first tick at or after
    /// their deadline, in drain order for ties. Cancelling a tick leaves
    /// undecided packets for the next call. Packet observations include
    /// payload bytes.
    pub async fn tick<V: AsRef<[Verdict]>>(&mut self, mut choices: impl FnMut(&Packet) -> V) {
        let now = Instant::now();
        let guard = &self.hosts.guard;
        while let Some(entry) = self.delayed.first_entry()
            && entry.key().0 <= now
        {
            let ((_, id), packet) = entry.remove_entry();
            sim::observe(format!("release {id}"));
            guard.deliver(packet);
        }

        let mut batch = Vec::new();
        guard.egress_all(&mut batch);
        self.outgoing.extend(batch);
        while let Some(packet) = self.outgoing.front() {
            self.serial += 1;
            let id = self.serial;
            let options = choices(packet);
            let options = options.as_ref();
            sim::observe(format!("packet {id} {packet:?} choices={options:?}"));
            let verdict = match options[sim::choose(options.len()).await] {
                Verdict::Pass => guard.evaluate(packet),
                other => other,
            };
            sim::observe(format!("route {id} {verdict:?}"));
            let packet = self.outgoing.pop_front().unwrap();
            match verdict {
                Verdict::Pass | Verdict::Deliver(Duration::ZERO) => guard.deliver(packet),
                Verdict::Deliver(delay) => {
                    self.delayed.insert((now + delay, id), packet);
                }
                Verdict::Drop => {}
            }
        }
    }
}

// A child can outlive the root's Network. Keep the installation alive until
// every wrapped future has closed its sockets, including on early shutdown.
struct Hosts {
    guard: EnterGuard,
    current: Cell<HostId>,
}

impl Hosts {
    fn select(&self, id: HostId) -> Restore<'_> {
        self.guard.set_current(id);
        Restore(self, self.current.replace(id))
    }
}

// A nested host future must return control to the enclosing host.
struct Restore<'a>(&'a Hosts, HostId);

impl Drop for Restore<'_> {
    fn drop(&mut self) {
        self.0.guard.set_current(self.1);
        self.0.current.set(self.1);
    }
}

struct OnHost<F> {
    future: Option<Pin<Box<F>>>,
    hosts: Rc<Hosts>,
    id: HostId,
}

impl<F: Future> Future for OnHost<F> {
    type Output = F::Output;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        let _restore = this.hosts.select(this.id);
        this.future.as_mut().unwrap().as_mut().poll(cx)
    }
}

impl<F> Drop for OnHost<F> {
    fn drop(&mut self) {
        let _restore = self.hosts.select(self.id);
        drop(self.future.take());
    }
}
