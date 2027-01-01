#![cfg(feature = "tokio")]

include!("../examples/allocation/main.rs");

use controller::*;
use verificable::testing::cases::{Cases, Status};

fn claim(id: u8, worker: u8) -> Request {
    Request {
        id,
        worker,
        op: Op::Claim,
    }
}

#[test]
fn receipts_survive_release_and_reallocation() {
    let mut state = State::default();
    let first = claim(1, 7);
    let release = Request {
        id: 3,
        worker: 7,
        op: Op::Release(1),
    };
    assert_eq!(decide(&mut state, first), Reply::Granted(1));
    let held = state.clone();
    assert_eq!(decide(&mut state, first), Reply::Granted(1));
    assert_eq!(decide(&mut state, claim(2, 9)), Reply::Busy);
    assert_eq!(decide(&mut state, claim(1, 9)), Reply::Reused);
    assert_eq!(state, held);

    assert_eq!(decide(&mut state, release), Reply::Released);
    assert_eq!(decide(&mut state, claim(4, 9)), Reply::Granted(3));
    let next = state.clone();
    assert_eq!(decide(&mut state, first), Reply::Granted(1));
    assert_eq!(decide(&mut state, release), Reply::Released);
    assert_eq!(
        decide(&mut state, Request { id: 5, ..release }),
        Reply::Stale
    );
    assert_eq!(
        decide(
            &mut state,
            Request {
                id: 6,
                op: Op::Release(3),
                ..release
            }
        ),
        Reply::Stale
    );
    assert_eq!(state, next);
    assert_eq!(state.owner, Some(9));
    assert_eq!(state.version, 3);
}

#[test]
fn a_new_lease_for_the_same_worker_rejects_the_old_version() {
    let mut state = State::default();
    let release = Request {
        id: 2,
        worker: 7,
        op: Op::Release(1),
    };
    assert_eq!(decide(&mut state, claim(1, 7)), Reply::Granted(1));
    assert_eq!(decide(&mut state, release), Reply::Released);
    assert_eq!(decide(&mut state, claim(3, 7)), Reply::Granted(3));
    let held = state.clone();
    assert_eq!(
        decide(&mut state, Request { id: 4, ..release }),
        Reply::Stale
    );
    assert_eq!(state, held);
}

#[test]
fn the_version_never_wraps_or_creates_a_partial_receipt() {
    let mut state = State {
        version: u8::MAX,
        ..State::default()
    };
    let before = state.clone();
    assert_eq!(decide(&mut state, claim(1, 7)), Reply::Exhausted);
    assert_eq!(state, before);
}

#[test]
fn a_real_service_and_a_controlled_service_agree_on_the_contract() {
    for (lose, paths) in [(false, 4), (true, 36)] {
        let input = Input { lose, ..INPUT };
        let actual = live(input, Mode::Messages).unwrap();
        let grants = std::cell::RefCell::new(std::collections::BTreeSet::new());
        let report = Cases::fixed([input]).check(
            "allocation-v1",
            |&input| model(input, Mode::Messages, Some(actual.clone())),
            |runtime| {
                let state = runtime.state();
                for event in &state.events {
                    if let sim::Event::Observed(note) = event
                        && note.starts_with("CAS 0 ")
                        && note.ends_with("applied=true")
                    {
                        grants.borrow_mut().insert(note.clone());
                    }
                }
                state
            },
        );
        assert_eq!(report.status, Status::Passed, "{report:?}");
        assert_eq!(report.paths, paths);
        assert_eq!(grants.borrow().len(), 2, "each worker must win somewhere");
    }
}

#[test]
fn bypassing_the_version_guard_can_grant_twice_even_with_one_slot() {
    let report = Cases::fixed([INPUT]).check(
        "overwrite-v1",
        |&input| model(input, Mode::Overwrite, None),
        sim::Runtime::state,
    );
    assert_eq!(report.status, Status::Failed);
    assert_eq!(
        report.first_failure.unwrap().kind(),
        &sim::Failure::Root("two grants without a release".into())
    );
}

#[test]
fn only_the_broken_reader_rejects_a_split_request() {
    let live_stream = live(INPUT, Mode::Streams).unwrap();
    let live_message = live(INPUT, Mode::Messages).unwrap();
    assert_eq!(live_message, live_stream);
    let report = Cases::fixed([INPUT]).check(
        "frames-v1",
        |&input| model(input, Mode::Streams, Some(live_stream.clone())),
        sim::Runtime::state,
    );
    assert_eq!(report.status, Status::Passed);
    assert_eq!(report.paths, 864);
    let report = Cases::fixed([INPUT]).check(
        "one-read-v1",
        |&input| model(input, Mode::OneRead, None),
        sim::Runtime::state,
    );
    assert_eq!(report.status, Status::Failed);
    let failed = report.first_failure.unwrap();
    assert_eq!(failed.trace().len(), 17);
    assert_eq!(
        failed.kind(),
        &sim::Failure::Root(connections::SHORT.into())
    );
    assert!(failed.states().iter().flat_map(|s| &s.events).any(
        |event| matches!(event, sim::Event::Observed(note) if note.ends_with("chose ReadLimit(1)"))
    ));
}

#[test]
fn shortest_witnesses_replay_all_steps_and_reject_drift() {
    use experiment::{Saved, record, replay, retry};
    use verificable::testing::cases::ReplayError;
    for (mode, decisions) in [(Mode::Overwrite, 7), (Mode::OneRead, 16)] {
        let original = record(mode).unwrap();
        let saved = Saved::decode(&original.encode().unwrap()).unwrap();
        assert_eq!(saved.input(), &INPUT);
        assert_eq!(saved.trace().len(), decisions);
        assert_eq!(saved.states().len(), decisions + 2);
        assert_eq!(
            replay(mode, &saved).unwrap()["replay_mode"],
            "controlled_path"
        );
        assert_eq!(retry(mode, &saved).unwrap()["replay_mode"], "input_only");
        let other = Input {
            lose: false,
            ..INPUT
        };
        assert!(matches!(
            saved.replay_for(
                saved.model(),
                &other,
                |&input| model(input, mode, None),
                sim::Runtime::state
            ),
            Err(ReplayError::Input)
        ));
        let changed_observer = |runtime: &sim::Runtime| {
            let mut state = runtime.state();
            if state
                .events
                .iter()
                .any(|e| matches!(e, sim::Event::Spawn(_)))
            {
                state
                    .events
                    .push(sim::Event::Observed("an unrecorded event".into()));
            }
            state
        };
        assert!(matches!(
            saved.replay(
                saved.model(),
                |&input| model(input, mode, None),
                changed_observer
            ),
            Err(ReplayError::States)
        ));
        assert!(matches!(
            saved.replay(
                saved.model(),
                |_| sim::Runtime::new(async {
                    sim::choose(2).await;
                    Ok(())
                }),
                sim::Runtime::state
            ),
            Err(ReplayError::Schedule(_))
        ));
        let fixed = if mode == Mode::Overwrite {
            Mode::Messages
        } else {
            Mode::Streams
        };
        assert!(
            saved
                .replay(
                    saved.model(),
                    |&input| model(input, fixed, None),
                    sim::Runtime::state
                )
                .is_err()
        );
        if mode == Mode::OneRead {
            let observations: Vec<_> = saved
                .states()
                .iter()
                .flat_map(|s| &s.events)
                .filter_map(|event| match event {
                    sim::Event::Observed(text) => Some(text.as_str()),
                    _ => None,
                })
                .collect();
            let commit = observations
                .iter()
                .position(|s| s.ends_with("applied=true"))
                .unwrap();
            let reset = observations
                .iter()
                .position(|s| s.ends_with("chose Reset"))
                .unwrap();
            assert!(commit < reset);
            assert!(observations.iter().any(|s| s.ends_with("Some(Conflict)")));
            assert!(
                observations
                    .iter()
                    .any(|s| s.ends_with("chose ReadLimit(1)"))
            );
            assert!(observations.last().unwrap().ends_with("read [4]"));
        }
    }
}

#[test]
fn an_interrupted_or_divergent_run_never_counts_as_a_pass() {
    use verificable::testing::{
        cases::{Config, Interruption},
        schedule::Limits,
    };
    for (steps, reason) in [(1, Interruption::StepLimit), (256, Interruption::PathLimit)] {
        let report = Cases::fixed([INPUT])
            .with(Config {
                limits: Limits {
                    paths: 1,
                    samples: 0,
                    steps,
                },
                ..Config::single()
            })
            .check(
                "limits",
                |&input| model(input, Mode::Streams, None),
                sim::Runtime::state,
            );
        assert_eq!(report.status, Status::Interrupted);
        assert_eq!(report.interruption, Some(reason));
    }
    let mut changed = live(INPUT, Mode::Messages).unwrap();
    changed.conflicts = 0;
    let report = Cases::fixed([INPUT]).check(
        "compare",
        |&input| model(input, Mode::Messages, Some(changed.clone())),
        sim::Runtime::state,
    );
    assert_eq!(report.status, Status::Failed);
    assert_eq!(
        report.first_failure.unwrap().kind(),
        &sim::Failure::Root("observable outcomes differ".into())
    );
}

#[tokio::test]
async fn the_codec_separates_frames_and_rejects_malformed_or_truncated_data() {
    use std::io::ErrorKind::{InvalidData, UnexpectedEof};
    use tokio::io::{AsyncWriteExt, duplex};
    let (mut client, server) = duplex(8);
    let mut server = wire::Frames(server);
    client.write_all(&[1, 7, 0, 0, 2, 9, 1, 4]).await.unwrap();
    assert_eq!(server.read_request().await.unwrap(), claim(1, 7));
    assert_eq!(
        server.read_request().await.unwrap(),
        Request {
            id: 2,
            worker: 9,
            op: Op::Release(4)
        }
    );
    for bytes in [[1, 7, 0, 3], [1, 7, 2, 0]] {
        client.write_all(&bytes).await.unwrap();
        assert_eq!(server.read_request().await.unwrap_err().kind(), InvalidData);
    }
    for bytes in [[0, 0], [1, 1], [7, 0]] {
        client.write_all(&bytes).await.unwrap();
        assert_eq!(server.read_reply().await.unwrap_err().kind(), InvalidData);
    }
    client.write_all(&[0]).await.unwrap();
    client.shutdown().await.unwrap();
    assert_eq!(server.read_reply().await.unwrap_err().kind(), UnexpectedEof);
    assert_eq!(server.read_reply().await.unwrap(), None);
    assert_eq!(
        server.read_request().await.unwrap_err().kind(),
        UnexpectedEof
    );
}

#[tokio::test]
async fn retry_once_with_the_original_request_and_propagate_other_errors() {
    use std::{cell::RefCell, collections::VecDeque, io};
    struct Script {
        responses: RefCell<VecDeque<io::Result<Option<Reply>>>>,
        calls: RefCell<Vec<Request>>,
        delays: RefCell<Vec<Duration>>,
    }
    impl Clock for Script {
        async fn sleep(&self, delay: Duration) {
            self.delays.borrow_mut().push(delay);
        }
    }
    impl Transport for Script {
        async fn send(&self, request: Request) -> io::Result<Option<Reply>> {
            self.calls.borrow_mut().push(request);
            self.responses
                .borrow_mut()
                .pop_front()
                .expect("extra attempt")
        }
    }
    let script = |responses| Script {
        responses: RefCell::new(responses),
        calls: RefCell::default(),
        delays: RefCell::default(),
    };
    let request = claim(3, 17);
    for first in [None, Some(Reply::Conflict)] {
        let client = script([Ok(first), Ok(Some(Reply::Granted(1)))].into());
        assert_eq!(execute(&client, request).await.unwrap(), Reply::Granted(1));
        assert_eq!(client.calls.take(), [request, request]);
        assert_eq!(client.delays.take(), [Duration::from_millis(1)]);
    }
    let client = script([Ok(None), Ok(None)].into());
    assert_eq!(
        execute(&client, request).await.unwrap_err().kind(),
        io::ErrorKind::Other
    );
    assert_eq!(client.calls.take(), [request, request]);
    let client = script([Err(io::ErrorKind::InvalidData.into())].into());
    assert_eq!(
        execute(&client, request).await.unwrap_err().kind(),
        io::ErrorKind::InvalidData
    );
    assert!(client.delays.take().is_empty());
    let client = script([Ok(Some(Reply::Stale))].into());
    assert_eq!(execute(&client, request).await.unwrap(), Reply::Stale);
    assert!(client.delays.take().is_empty());
}
