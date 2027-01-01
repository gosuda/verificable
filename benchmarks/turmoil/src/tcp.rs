//! Async endpoints on two simulated hosts. Only the scheduler advances time.
use super::{CONNECT_TIMEOUT, DELAY, Ledger, NO_RECEIPT, PENDING_RETRY, RETRY, Scope};
use std::{
    cell::Cell,
    collections::VecDeque,
    future::{Future, ready},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use turmoil_net::{
    EnterGuard, HostId, KernelConfig, Net, Packet, Transport, Verdict,
    shim::tokio::net::{TcpListener, TcpStream},
};
use verificable::testing::sim::{
    self,
    time::{Instant, sleep, timeout},
};

const SERVER: (&str, u16) = ("refund", 9000);
const TICK: Duration = Duration::from_millis(1);

// The socket shim consults thread-local state on both poll AND close.
// Field order keeps the guard alive while the future's sockets are dropped,
// even when Runtime shuts down the root before its suspended children.
struct OnHost<F> {
    future: Pin<Box<F>>,
    guard: Rc<EnterGuard>,
    host: HostId,
}

impl<F: Future> Future for OnHost<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<F::Output> {
        self.guard.set_current(self.host);
        self.future.as_mut().poll(cx)
    }
}

impl<F> Drop for OnHost<F> {
    fn drop(&mut self) {
        self.guard.set_current(self.host);
    }
}

fn io(error: std::io::Error) -> String {
    format!("socket error: {error}")
}

async fn client(request: [u8; 2]) -> Result<u8, String> {
    let deadline = Duration::from_millis(RETRY);
    let mut stream = timeout(deadline, TcpStream::connect(SERVER))
        .await
        .map_err(|_| CONNECT_TIMEOUT)?
        .map_err(io)?;
    sim::observe(format!(
        "connected {} -> {}",
        stream.local_addr().map_err(io)?,
        stream.peer_addr().map_err(io)?
    ));
    for attempt in 1..=2 {
        stream.write_all(&request).await.map_err(io)?;
        sim::observe(format!("request {attempt} {request:?}"));
        let mut reply = [0; 2];
        match timeout(deadline, stream.read_exact(&mut reply)).await {
            Ok(n) => {
                n.map_err(io)?;
                sim::observe(format!("receipt {attempt} {reply:?}"));
                if reply != [request[0], 70] {
                    return Err("unexpected receipt".into());
                }
                return Ok(attempt);
            }
            Err(_) => sim::observe(format!("timeout {attempt}")),
        }
    }
    Err(NO_RECEIPT.into())
}

async fn server(listener: TcpListener, broken: bool, received: Rc<Cell<u8>>) -> Result<(), String> {
    let (mut stream, peer) = listener.accept().await.map_err(io)?;
    sim::observe(format!("accepted {peer}"));
    let mut ledger = Ledger::new(broken);
    loop {
        let mut request = [0; 2];
        stream.read_exact(&mut request).await.map_err(io)?;
        received.set(received.get() + 1);
        let result = ledger.apply(request);
        sim::observe(format!("commit {request:?} balance={}", ledger.balance));
        let reply = [request[0], result?];
        stream.write_all(&reply).await.map_err(io)?;
        sim::observe(format!("reply {reply:?}"));
    }
}

// Each ready branch maps 1:1 to a sim::Step::Choose. Even a constrained
// packet has its own (one-way) choice. No rule or random draw chooses for sim.
async fn verdict(variable: bool) -> Verdict {
    if variable {
        sim::select! {
            _ = ready(()) => Verdict::Deliver(Duration::ZERO),
            _ = ready(()) => Verdict::Deliver(Duration::from_millis(DELAY)),
            _ = ready(()) => Verdict::Drop,
        }
    } else {
        sim::select! { _ = ready(()) => Verdict::Deliver(Duration::ZERO) }
    }
}

#[derive(Default)]
struct Wire {
    serial: usize,
    saw_reply: bool,
    delayed: VecDeque<(Instant, usize, Packet)>,
}

impl Wire {
    async fn tick(&mut self, net: &EnterGuard, scope: Scope) -> Result<(), String> {
        while self
            .delayed
            .front()
            .is_some_and(|(due, ..)| *due <= Instant::now())
        {
            let (_, id, packet) = self.delayed.pop_front().unwrap();
            sim::observe(format!("release {id}"));
            net.deliver(packet);
        }
        let mut out = Vec::new();
        net.egress_all(&mut out);
        for packet in out {
            let Transport::Tcp(segment) = &packet.payload else {
                return Err("unexpected non-TCP packet".into());
            };
            if net.evaluate(&packet) != Verdict::Pass {
                return Err("unexpected packet rule".into());
            }
            let reply = segment.src_port == SERVER.1 && !segment.payload.is_empty();
            let variable = scope == Scope::EverySend || (reply && !self.saw_reply);
            self.saw_reply |= reply;
            self.serial += 1;
            let id = self.serial;
            sim::observe(format!("packet {id} {packet:?}"));
            let decision = verdict(variable).await;
            sim::observe(format!("route {id} {decision:?}"));
            match decision {
                Verdict::Deliver(Duration::ZERO) => net.deliver(packet),
                Verdict::Deliver(delay) => {
                    self.delayed.push_back((Instant::now() + delay, id, packet))
                }
                Verdict::Drop => {}
                Verdict::Pass => return Err("missing packet decision".into()),
            }
        }
        Ok(())
    }
}

pub fn start(request: [u8; 2], scope: Scope, broken: bool, retx: u32) -> sim::Runtime {
    sim::Runtime::new(async move {
        if tokio::runtime::Handle::try_current().is_ok() {
            return Err("unexpected Tokio runtime".into());
        }
        if turmoil_net::lookup_host(SERVER.0).is_some() {
            return Err("network still installed".into());
        }
        sim::observe(format!(
            "start scope={scope:?} broken={broken} retx={retx} tokio_runtime=false"
        ));
        let mut net = Net::with_config(KernelConfig::default().retx_threshold(retx));
        let seller = net.add_host(SERVER.0);
        let buyer = net.add_host("buyer");
        let guard = Rc::new(net.enter());
        for name in [SERVER.0, "buyer"] {
            if !turmoil_net::netstat(name).entries.is_empty() {
                return Err("stale socket".into());
            }
        }
        guard.set_current(seller);
        let listener = TcpListener::bind(SERVER).await.map_err(io)?;
        let received = Rc::new(Cell::new(0));
        let server = sim::spawn(OnHost {
            future: Box::pin(server(listener, broken, received.clone())),
            guard: guard.clone(),
            host: seller,
        });
        let client = sim::spawn(OnHost {
            future: Box::pin(client(request)),
            guard: guard.clone(),
            host: buyer,
        });
        let mut wire = Wire::default();
        // A finite client deadline also covers stalls during the handshake.
        loop {
            sleep(TICK).await;
            if server.is_finished() || client.is_finished() {
                break;
            }
            wire.tick(&guard, scope).await?;
        }
        sim::observe(format!(
            "at stop: received={} pending={} server={:?} buyer={:?}",
            received.get(),
            wire.delayed.len(),
            turmoil_net::netstat(SERVER.0),
            turmoil_net::netstat("buyer")
        ));
        // The server keeps reading until a violation or cancellation.
        if server.is_finished() {
            client.abort();
            let reply = client.await;
            let result = server.await.map_err(|e| e.to_string())?;
            // A confirmed debit violation takes precedence over a coincident
            // application deadline. Unexpected client errors still fail the run.
            match reply {
                Ok(Err(error)) if error != NO_RECEIPT => Err(error),
                _ => result,
            }
        } else {
            server.abort();
            if !server.await.is_err_and(|e| e.is_cancelled()) {
                return Err("server did not cancel".into());
            }
            let sent = client.await.map_err(|e| e.to_string())??;
            // An old response can arrive before the server reads the retry.
            // Do not count such a prefix as a clean control.
            if received.get() != sent {
                return Err(PENDING_RETRY.into());
            }
            Ok(())
        }
    })
}
