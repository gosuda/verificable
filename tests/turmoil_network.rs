#![cfg(feature = "tokio")]

use std::future::pending;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use verificable::testing::{
    cases::{self, Cases, ReplayError, Status},
    schedule::{self, Mismatch, Outcome},
    sim::{
        self, Runtime,
        time::{Duration, Instant, sleep, timeout},
    },
    turmoil::{
        net::{
            self, KernelConfig, Latency, Net, Transport,
            Verdict::{Deliver, Drop, Pass},
            shim::tokio::net::{TcpListener, TcpStream, UdpSocket},
        },
        network::Network,
    },
};

const SERVER: (&str, u16) = ("server", 9000);
const TICK: Duration = Duration::from_millis(2);

fn exchange(request: u8) -> Runtime {
    Runtime::new(async move {
        assert!(tokio::runtime::Handle::try_current().is_err());
        assert!(net::lookup_host(SERVER.0).is_none());
        // Keep TCP retransmission outside the client's deadline.
        let mut net = Net::with_config(KernelConfig::default().retx_threshold(100));
        let server = net.add_host(SERVER.0);
        let client = net.add_host("client");
        let mut wire = Network::enter(net);
        let server = sim::spawn(wire.on(server, async move {
            let listener = TcpListener::bind(SERVER).await.unwrap();
            let (mut stream, peer) = listener.accept().await.unwrap();
            assert_eq!(peer.ip(), net::lookup_host("client").unwrap());
            let byte = stream.read_u8().await.unwrap();
            stream.write_u8(byte).await.unwrap();
            pending::<()>().await;
        }));
        let client = sim::spawn(wire.on(client, async move {
            let mut stream = TcpStream::connect(SERVER).await.unwrap();
            stream.write_u8(request).await.unwrap();
            let reply = timeout(Duration::from_millis(9), stream.read_u8()).await;
            match reply {
                Ok(byte) => {
                    assert_eq!(byte.unwrap(), request);
                    sim::observe("echo received");
                    Ok(())
                }
                Err(_) => Err("echo timed out".to_string()),
            }
        }));
        while !client.is_finished() {
            sleep(TICK).await;
            wire.tick(|packet| match &packet.payload {
                Transport::Tcp(segment)
                    if segment.src_port == SERVER.1 && !segment.payload.is_empty() =>
                {
                    vec![Deliver(Duration::ZERO), Deliver(TICK), Drop]
                }
                _ => vec![Pass],
            })
            .await;
        }
        server.abort();
        assert!(server.await.unwrap_err().is_cancelled());
        client.await.unwrap()
    })
}

#[test]
fn tcp_echo_arrives_immediately_or_late_and_the_lost_reply_replays() {
    let start = |&request: &u8| exchange(request);
    let receipts = std::cell::RefCell::new(Vec::new());
    let report = Cases::fixed([7]).check("echo", start, |runtime| {
        let state = runtime.state();
        if state
            .events
            .contains(&sim::Event::Observed("echo received".into()))
        {
            receipts.borrow_mut().push(state.now - Instant::default());
        }
        state
    });
    assert_eq!(report.status, Status::Failed);
    assert!(!report.interrupted);
    assert_eq!((report.paths, report.failures, report.samples), (30, 6, 0));
    let mut receipts = receipts.into_inner();
    receipts.sort();
    receipts.dedup();
    assert_eq!(receipts, [4 * TICK, 5 * TICK]);
    let original = report.first_failure.unwrap();
    assert_eq!(
        original.kind(),
        &sim::Failure::Root("echo timed out".into())
    );
    assert!(
        original
            .trace()
            .iter()
            .any(|step| matches!(step.chosen, sim::Step::Choose { branch: 2, .. }))
    );
    assert!(original.states().iter().flat_map(|s| &s.events).any(
        |e| matches!(e, sim::Event::Observed(s) if s.starts_with("route ") && s.ends_with(" Drop"))
    ));
    type Saved = cases::Failure<u8, sim::Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&original.encode().unwrap()).unwrap();
    assert_eq!(saved, original);
    for n in 0..saved.trace().len() {
        let run = schedule::replay(&mut start(&7), &saved.trace()[..n]);
        assert_eq!(run.outcome, Outcome::Diverged(Mismatch::Truncated));
        assert!(net::lookup_host(SERVER.0).is_none());
    }
    saved.replay_for("echo", &7, start, Runtime::state).unwrap();
    // The same timeout with different bytes must fail the state comparison.
    assert!(matches!(
        saved.replay("echo", |&n| exchange(n + 1), Runtime::state),
        Err(ReplayError::States)
    ));
    assert!(net::lookup_host(SERVER.0).is_none());
}

#[test]
fn udp_obeys_rules_and_explicit_overrides_in_deadline_then_send_order() {
    let mut runtime = Runtime::new(async {
        let mut net = Net::new();
        let server = net.add_host(SERVER.0);
        let client = net.add_host("client");
        net.rule(Latency::fixed(TICK));
        let mut wire = Network::enter(net);
        let received = sim::spawn(wire.on(server, async {
            let socket = UdpSocket::bind(SERVER).await.unwrap();
            let mut arrivals = Vec::new();
            let mut buf = [0];
            for _ in 0..4 {
                socket.recv_from(&mut buf).await.unwrap();
                arrivals.push((buf[0], Instant::now() - Instant::default()));
            }
            arrivals
        }));
        wire.on(client, async {
            let socket = UdpSocket::bind(("client", 9000)).await.unwrap();
            for byte in 1..=5 {
                socket.send_to(&[byte], SERVER).await.unwrap();
            }
        })
        .await;
        sleep(TICK).await;
        // Cancel with the first choice pending. All five packets must remain.
        sim::select! {
            biased;
            _ = wire.tick(|_| [Drop]) => panic!("missing packet choice"),
            _ = async {} => (),
        }
        wire.tick(|packet| {
            let Transport::Udp(data) = &packet.payload else {
                panic!("expected UDP")
            };
            [match data.payload[0] {
                1 => Deliver(3 * TICK),
                2 => Pass,
                3 => Deliver(TICK),
                4 => Drop,
                _ => Deliver(Duration::ZERO),
            }]
        })
        .await;
        for _ in 0..3 {
            sleep(TICK).await;
            wire.tick(|_| [Pass]).await;
        }
        assert_eq!(
            received.await.unwrap(),
            [(5, TICK), (2, 2 * TICK), (3, 2 * TICK), (1, 4 * TICK)]
        );
        Ok(())
    });
    assert_eq!(
        schedule::run(&mut runtime, 19, 64).outcome,
        Outcome::Complete
    );
}

#[test]
fn nested_polls_and_cancellation_restore_the_outer_host() {
    let mut runtime = Runtime::new(async {
        let mut net = Net::new();
        let inner = net.add_host("inner");
        let outer = net.add_host("outer");
        let wire = Network::enter(net);
        wire.on(outer, async {
            let socket = UdpSocket::bind(("outer", 9000)).await.unwrap();
            let address = socket.local_addr().unwrap();
            let other = wire.on(inner, async {
                let _socket = UdpSocket::bind(("inner", 9000)).await.unwrap();
                pending::<()>().await;
            });
            sim::select! {
                biased;
                _ = other => unreachable!(),
                _ = async {
                    assert_eq!(net::netstat("inner").entries.len(), 1);
                    assert_eq!(socket.local_addr().unwrap(), address);
                } => (),
            }
            assert!(net::netstat("inner").entries.is_empty());
            assert_eq!(socket.local_addr().unwrap(), address);
        })
        .await;
        Ok(())
    });
    assert_eq!(schedule::run(&mut runtime, 0, 8).outcome, Outcome::Complete);
}

#[test]
fn concurrent_listeners_close_only_on_their_own_host() {
    let search = schedule::explore(|| {
        Runtime::new(async {
            let mut net = Net::new();
            let hosts = ["west", "east"].map(|name| (name, net.add_host(name)));
            let wire = Network::enter(net);
            let [west, east] = hosts.map(|(name, id)| {
                sim::spawn(wire.on(id, async move {
                    let listener = TcpListener::bind((name, 9000)).await.unwrap();
                    sim::task::yield_now().await;
                    assert_eq!(
                        listener.local_addr().unwrap().ip(),
                        net::lookup_host(name).unwrap()
                    );
                    pending::<()>().await;
                }))
            });
            sleep(TICK).await;
            assert_eq!(net::netstat("east").entries.len(), 1);
            east.abort();
            assert!(east.await.unwrap_err().is_cancelled());
            assert!(net::netstat("east").entries.is_empty());
            assert_eq!(net::netstat("west").entries.len(), 1);
            // The runtime drops the root before cancelling this detached task.
            drop(west);
            Ok(())
        })
    });
    assert!(search.exhaustive() && search.paths > 1);
    assert_eq!(search.failures, 0);
    assert!(net::lookup_host("west").is_none());
}
