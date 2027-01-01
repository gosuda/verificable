#![cfg(feature = "tokio")]

use std::{io::ErrorKind, pin::pin, task::Poll, time::Duration};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use verificable::testing::{
    cases::{self, Cases, ReplayError, Status},
    schedule::{self, Model, Outcome},
    sim::{
        self, Event, Runtime, Step,
        stream::{self, Action::*, Stream},
    },
};

async fn pair(size: usize) -> (Stream, Stream) {
    let (dial, mut listener) = stream::listen(size).unwrap();
    let client = dial.connect().unwrap();
    (client, listener.accept().await.unwrap())
}

fn complete(start: impl Fn() -> Runtime) -> usize {
    let search = schedule::explore_with(start, |_, path| {
        assert_eq!(path.outcome, Outcome::Complete, "{path:?}");
    });
    assert!(search.exhaustive() && search.paths > 0);
    search.paths
}

#[test]
fn choices_limit_one_nonempty_transfer_and_keep_the_remaining_bytes() {
    let paths = complete(|| {
        Runtime::new(async {
            let (mut client, mut server) = pair(8).await;
            let write = client.choose(&[Pass, WriteLimit(2)]).await.unwrap();
            let read = server
                .choose(&[Pass, ReadLimit(1), ReadLimit(3)])
                .await
                .unwrap();
            assert_eq!(client.write(&[]).await.unwrap(), 0);
            let n = client.write(b"ping").await.unwrap();
            assert_eq!(n, if write == Pass { 4 } else { 2 });
            client.write_all(&b"ping!"[n..]).await.unwrap();
            let mut bytes = [0; 5];
            assert_eq!(server.read(&mut []).await.unwrap(), 0);
            let count = server.read(&mut bytes).await.unwrap();
            assert_eq!(count, if let ReadLimit(size) = read { size } else { 5 });
            server.read_exact(&mut bytes[count..]).await.unwrap();
            assert_eq!(&bytes, b"ping!");
            Ok(())
        })
    });
    assert_eq!(paths, 6);
}

#[test]
fn closing_the_write_half_delivers_the_queued_prefix_then_eof() {
    let paths = complete(|| {
        Runtime::new(async {
            let (mut client, mut server) = pair(4).await;
            client.write_all(b"ping").await.unwrap();
            let effect = client.choose(&[Pass, CloseWrite]).await.unwrap();
            if effect == Pass {
                client.shutdown().await.unwrap();
            }
            client.shutdown().await.unwrap();
            assert_eq!(
                client.write(b"x").await.unwrap_err().kind(),
                ErrorKind::BrokenPipe
            );
            let mut data = Vec::new();
            server.read_to_end(&mut data).await.unwrap();
            assert_eq!(data, b"ping");
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
            server.write_all(b"pong").await.unwrap();
            drop(server);
            data.clear();
            client.read_to_end(&mut data).await.unwrap();
            assert_eq!(data, b"pong");
            Ok(())
        })
    });
    assert_eq!(paths, 2);
}

#[test]
fn stalling_preserves_earlier_and_later_bytes_and_applies_backpressure() {
    complete(|| {
        Runtime::new(async {
            let (mut client, mut server) = pair(3).await;
            client.write_all(b"A").await.unwrap();
            server.choose(&[Stall]).await.unwrap();
            client.write_all(b"BC").await.unwrap();
            server.write_all(b"XY").await.unwrap();
            let wait = Duration::from_millis(1);
            assert!(sim::time::timeout(wait, client.write(b"D")).await.is_err());
            let mut data = [0; 3];
            assert!(
                sim::time::timeout(wait, client.read(&mut data))
                    .await
                    .is_err()
            );
            assert!(
                sim::time::timeout(wait, server.read(&mut data))
                    .await
                    .is_err()
            );
            let reader = sim::spawn(async move {
                server.read_exact(&mut data).await.unwrap();
                assert_eq!(&data, b"ABC");
                let mut last = [0];
                server.read_exact(&mut last).await.unwrap();
                assert_eq!(&last, b"D");
            });
            sim::time::sleep(wait).await;
            client.choose(&[Resume]).await.unwrap();
            client.write_all(b"D").await.unwrap();
            client.read_exact(&mut data[..2]).await.unwrap();
            assert_eq!(&data[..2], b"XY");
            reader.await.unwrap();
            Ok(())
        })
    });
}

#[test]
fn reset_discards_both_queues_and_wakes_waiting_io() {
    for blocked_write in [false, true] {
        complete(|| {
            Runtime::new(async move {
                let (mut client, mut server) = pair(1).await;
                client.write_all(b"a").await.unwrap();
                server.write_all(b"z").await.unwrap();
                server.choose(&[Stall]).await.unwrap();
                let child = sim::spawn(async move {
                    let err = if blocked_write {
                        client.write(b"b").await.unwrap_err()
                    } else {
                        client.read(&mut [0]).await.unwrap_err()
                    };
                    assert_eq!(err.kind(), ErrorKind::ConnectionReset);
                    assert_eq!(
                        client.read(&mut [0]).await.unwrap_err().kind(),
                        ErrorKind::ConnectionReset
                    );
                    assert_eq!(
                        client.write(b"x").await.unwrap_err().kind(),
                        ErrorKind::ConnectionReset
                    );
                });
                sim::time::sleep(Duration::from_secs(1)).await;
                server.choose(&[Reset]).await.unwrap();
                assert_eq!(
                    server.choose(&[Resume]).await.unwrap_err().kind(),
                    ErrorKind::ConnectionReset
                );
                assert_eq!(
                    server.flush().await.unwrap_err().kind(),
                    ErrorKind::ConnectionReset
                );
                assert_eq!(
                    server.shutdown().await.unwrap_err().kind(),
                    ErrorKind::ConnectionReset
                );
                child.await.unwrap();
                Ok(())
            })
        });
    }
}

#[test]
fn cancelled_choices_withdraw_their_ticket_and_do_not_apply() {
    let paths = complete(|| {
        Runtime::new(async {
            let (mut client, mut server) = pair(2).await;
            {
                let mut effect = pin!(client.choose(&[Reset, WriteLimit(1)]));
                std::future::poll_fn(|cx| {
                    assert!(effect.as_mut().poll(cx).is_pending());
                    Poll::Ready(())
                })
                .await;
            }
            assert_eq!(client.write(b"ok").await.unwrap(), 2);
            let mut data = [0; 2];
            server.read_exact(&mut data).await.unwrap();
            assert_eq!(&data, b"ok");
            Ok(())
        })
    });
    assert_eq!(paths, 1);
}

#[test]
fn invalid_menus_and_closed_listeners_fail_explicitly() {
    complete(|| {
        Runtime::new(async {
            assert_eq!(
                stream::listen(0).unwrap_err().kind(),
                ErrorKind::InvalidInput
            );
            let (dial, mut listener) = stream::listen(2).unwrap();
            let mut first = dial.connect().unwrap();
            let mut second = dial.clone().connect().unwrap();
            first.write_all(b"1").await.unwrap();
            second.write_all(b"2").await.unwrap();
            drop(dial);
            for value in b"12" {
                let mut byte = [0];
                listener
                    .accept()
                    .await
                    .unwrap()
                    .read_exact(&mut byte)
                    .await
                    .unwrap();
                assert_eq!(byte, [*value]);
            }
            assert_eq!(
                listener.accept().await.unwrap_err().kind(),
                ErrorKind::NotConnected
            );
            let (dial, listener) = stream::listen(2).unwrap();
            drop(listener);
            assert_eq!(
                dial.connect().unwrap_err().kind(),
                ErrorKind::ConnectionRefused
            );
            for menu in [&[][..], &[Pass, ReadLimit(0)], &[WriteLimit(0)]] {
                assert_eq!(
                    first.choose(menu).await.unwrap_err().kind(),
                    ErrorKind::InvalidInput
                );
            }
            Ok(())
        })
    });
}

#[test]
fn exact_replay_binds_the_menu_the_bytes_and_the_selected_actions() {
    fn start(limit: usize, payload: [u8; 2], alternate: stream::Action) -> Runtime {
        Runtime::new(async move {
            let (mut client, mut server) = pair(2).await;
            client.choose(&[WriteLimit(1)]).await.unwrap();
            client.choose(&[Stall]).await.unwrap();
            client.write_all(&payload).await.unwrap();
            client.choose(&[Resume]).await.unwrap();
            client.choose(&[CloseWrite]).await.unwrap();
            server.choose(&[alternate, ReadLimit(limit)]).await.unwrap();
            if server.read(&mut [0; 2]).await.unwrap() == 1 {
                server.choose(&[Reset]).await.unwrap();
                return Err("short read".into());
            }
            Ok(())
        })
    }
    let model = |_: &u8| start(1, *b"ab", Pass);
    let report = Cases::fixed([1]).check("bytes-v1", model, Runtime::state);
    assert_eq!(
        (report.status, report.paths, report.failures),
        (Status::Failed, 2, 1)
    );
    type Saved = cases::Failure<u8, Step, sim::Failure, sim::State>;
    let saved = Saved::decode(&report.first_failure.unwrap().encode().unwrap()).unwrap();
    let choices: Vec<_> = saved
        .trace()
        .iter()
        .filter_map(|decision| match decision.chosen {
            Step::Choose { branch, .. } => Some(branch),
            _ => None,
        })
        .collect();
    assert_eq!(choices, [0, 0, 0, 0, 1, 0]);
    saved
        .replay_for("bytes-v1", &1, model, Runtime::state)
        .unwrap();
    assert!(
        saved
            .states()
            .iter()
            .flat_map(|s| &s.events)
            .any(|e| matches!(e, Event::Observed(note) if note.contains("WriteLimit(1)")))
    );
    assert!(matches!(
        saved.replay("bytes-v1", |_| start(1, *b"ac", Pass), Runtime::state),
        Err(ReplayError::States)
    ));
    assert!(matches!(
        saved.replay("bytes-v1", |_| start(1, *b"ab", CloseWrite), Runtime::state),
        Err(ReplayError::States)
    ));
    assert!(
        saved
            .replay("bytes-v1", |_| start(2, *b"ab", Pass), Runtime::state)
            .is_err()
    );
}

#[test]
fn a_pending_accept_blocks_and_a_stale_endpoint_cannot_cross_paths() {
    let mut blocked = Runtime::new(async {
        let (_dial, mut listener) = stream::listen(1).unwrap();
        listener.accept().await.unwrap();
        Ok(())
    });
    assert_eq!(schedule::run(&mut blocked, 0, 3).outcome, Outcome::Blocked);
    let old = std::rc::Rc::new(std::cell::RefCell::new(None));
    let slot = old.clone();
    let mut source = Runtime::new(async move {
        let pair = pair(1).await;
        slot.replace(Some(pair));
        Ok(())
    });
    assert_eq!(schedule::run(&mut source, 0, 3).outcome, Outcome::Complete);
    let (mut client, _server) = old.take().unwrap();
    let mut fresh = Runtime::new(async move {
        client.write_all(b"x").await.unwrap();
        Ok(())
    });
    assert!(matches!(
        schedule::run(&mut fresh, 0, 3).outcome,
        Outcome::Failed(sim::Failure::Panic { .. })
    ));
    assert!(source.runnable().is_none());
}

#[test]
fn pending_operations_keep_their_byte_limits_and_stalls_are_local() {
    complete(|| {
        Runtime::new(async {
            let (dial, mut listener) = stream::listen(3).unwrap();
            let mut first = dial.connect().unwrap();
            let mut server = listener.accept().await.unwrap();
            server.choose(&[ReadLimit(2)]).await.unwrap();
            let mut bytes = [0; 3];
            let delay = Duration::from_millis(1);
            assert!(
                sim::time::timeout(delay, server.read(&mut bytes))
                    .await
                    .is_err()
            );
            first.choose(&[Stall]).await.unwrap();
            first.write_all(b"abc").await.unwrap();
            first.choose(&[WriteLimit(1)]).await.unwrap();
            assert!(sim::time::timeout(delay, first.write(b"de")).await.is_err());
            let mut other = dial.connect().unwrap();
            let mut peer = listener.accept().await.unwrap();
            other.write_all(b"xyz").await.unwrap();
            peer.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"xyz");
            first.choose(&[Resume]).await.unwrap();
            assert_eq!(server.read(&mut bytes).await.unwrap(), 2);
            assert_eq!(&bytes[..2], b"ab");
            assert_eq!(first.write(b"de").await.unwrap(), 1);
            assert_eq!(first.write(b"e").await.unwrap(), 1);
            server.read_exact(&mut bytes).await.unwrap();
            assert_eq!(&bytes, b"cde");
            Ok(())
        })
    });
}

#[test]
fn ordinary_blocked_reads_wake_on_reset_and_held_eof_waits_for_resume() {
    complete(|| {
        Runtime::new(async {
            let (mut client, mut server) = pair(1).await;
            let reader = sim::spawn(async move { client.read(&mut [0]).await });
            sim::time::sleep(Duration::from_millis(1)).await;
            server.choose(&[Reset]).await.unwrap();
            assert_eq!(
                reader.await.unwrap().unwrap_err().kind(),
                ErrorKind::ConnectionReset
            );

            let (mut client, mut server) = pair(1).await;
            client.choose(&[Stall]).await.unwrap();
            client.shutdown().await.unwrap();
            assert!(
                sim::time::timeout(Duration::from_millis(1), server.read(&mut [0]))
                    .await
                    .is_err()
            );
            server.choose(&[Resume]).await.unwrap();
            assert_eq!(server.read(&mut [0]).await.unwrap(), 0);
            Ok(())
        })
    });
}

#[test]
fn a_cancelled_accept_leaves_the_next_connection_available() {
    complete(|| {
        Runtime::new(async {
            let (dial, mut listener) = stream::listen(1).unwrap();
            assert!(
                sim::time::timeout(Duration::from_millis(1), listener.accept())
                    .await
                    .is_err()
            );
            let accept = sim::spawn(async move { listener.accept().await });
            sim::time::sleep(Duration::from_millis(1)).await;
            let mut client = dial.connect().unwrap();
            client.write_all(b"x").await.unwrap();
            let mut server = accept.await.unwrap().unwrap();
            let mut byte = [0];
            server.read_exact(&mut byte).await.unwrap();
            assert_eq!(byte, [b'x']);
            drop(server);
            assert_eq!(
                client.write(&byte).await.unwrap_err().kind(),
                ErrorKind::BrokenPipe
            );
            Ok(())
        })
    });
}
