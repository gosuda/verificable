use super::*;
use std::cell::{Cell, RefCell};
use verificable::testing::{cases::ReplayError, schedule::Mismatch};

#[test]
fn refund_oracle_distinguishes_duplicate_debits() {
    let mut good = Ledger::new(false);
    assert_eq!(good.apply([7, 30]), Ok(70));
    assert_eq!(good.apply([7, 30]), Ok(70));
    let mut bad = Ledger::new(true);
    assert_eq!(bad.apply([7, 30]), Ok(70));
    assert_eq!(bad.apply([7, 30]), Err(DUPLICATE));
    assert_eq!(bad.balance, 40);
}

#[test]
fn whole_messages_cover_exactly_three_first_reply_faults() {
    for broken in [true, false] {
        let mut reached = Vec::new();
        let search = schedule::explore_bounded(
            SEED,
            LIMITS,
            || messages::start(Scope::FirstReply, broken),
            |m, path| reached.push((m.protocol.balance(), path.outcome.clone())),
        );
        assert!(search.exhaustive());
        assert_eq!(search.paths, 3);
        assert_eq!(search.failures, usize::from(broken));
        assert_eq!(reached[0], (70, Outcome::Complete));
        assert_eq!(reached[1], (70, Outcome::Complete));
        if broken {
            assert_eq!(
                reached[2],
                (40, Outcome::Failed(network::Failure::Protocol(DUPLICATE)))
            );
        } else {
            assert_eq!(reached[2], (70, Outcome::Complete));
        }
    }
}

#[test]
fn failure_requires_the_entire_history() {
    let saved = record().unwrap();
    let text = include_str!("../raw/refund.case");
    let loaded = decode(text).unwrap();
    assert_eq!(saved, loaded);
    replay(&loaded).unwrap();
    assert!(decode(&text.replace("balance=40", "balance=70")).is_err());
    // Keep the last state and every decision, changing only an earlier observation.
    let changed = loaded.replay_for(MODEL, &REQUEST, witness, |runtime| {
        let mut state = runtime.state();
        if state
            .events
            .iter()
            .any(|e| matches!(e, sim::Event::Observed(s) if s.starts_with("request 1 ")))
        {
            state.events.push(sim::Event::Observed("drift".into()));
        }
        state
    });
    assert!(matches!(changed, Err(ReplayError::States)));
    assert!(matches!(
        loaded.replay_for(MODEL, &[7, 31], witness, sim::Runtime::state),
        Err(ReplayError::Input)
    ));
    assert!(matches!(
        loaded.replay_for(
            MODEL,
            &REQUEST,
            |&request| tcp::start(request, Scope::EverySend, true, RETX),
            sim::Runtime::state
        ),
        Err(ReplayError::Schedule(Mismatch::RunnableChanged))
    ));
}

#[test]
fn same_thread_cleanup_after_every_prefix_and_replay() {
    let saved = record().unwrap();
    for steps in 0..saved.trace().len() {
        let mut model = witness(&REQUEST);
        let path = schedule::replay(&mut model, &saved.trace()[..steps]);
        assert_eq!(path.outcome, Outcome::Diverged(Mismatch::Truncated));
        assert_eq!(path.trace.len(), steps);
        drop(model);
        assert_eq!(turmoil_net::lookup_host("refund"), None);
    }
    replay(&saved).unwrap();
    assert_eq!(turmoil_net::lookup_host("refund"), None);
    assert_eq!(record().unwrap(), saved);
}

#[test]
fn the_recording_loses_the_committed_reply_before_retrying_the_same_bytes() {
    let saved = record().unwrap();
    let mut events = Vec::new();
    let mut packets = 0;
    let mut branches = Vec::new();
    for state in saved.states() {
        let tick = (state.now - sim::time::Instant::default()).as_millis();
        for event in &state.events {
            match event {
                sim::Event::Observed(s) if s.starts_with("packet ") => packets += 1,
                sim::Event::Observed(s)
                    if ["request ", "commit ", "timeout ", "route 6 "]
                        .iter()
                        .any(|prefix| s.starts_with(prefix)) =>
                {
                    events.push((tick, s.as_str()))
                }
                sim::Event::RegisteredChoice { branches: n, .. } => branches.push(*n),
                _ => {}
            }
        }
    }
    assert_eq!(packets, 8);
    assert_eq!(branches, [1, 1, 1, 1, 1, 3, 1, 1]);
    assert_eq!(
        events,
        [
            (2, "request 1 [7, 30]"),
            (3, "commit [7, 30] balance=70"),
            (4, "route 6 Drop"),
            (7, "timeout 1"),
            (7, "request 2 [7, 30]"),
            (8, "commit [7, 30] balance=40"),
        ]
    );
}

fn successful_paths(broken: bool, retx: u32) -> Vec<(u128, String)> {
    let events = RefCell::new(Vec::new());
    let result = Cases::fixed([REQUEST]).check(
        MODEL,
        |&request| tcp::start(request, Scope::FirstReply, broken, retx),
        |r| {
            let state = r.state();
            let tick = (state.now - sim::time::Instant::default()).as_millis();
            for event in &state.events {
                if let sim::Event::Observed(s) = event {
                    events.borrow_mut().push((tick, s.clone()));
                }
            }
            state
        },
    );
    assert_eq!(result.status, cases::Status::Passed);
    events.into_inner()
}

#[test]
fn all_routes_are_scheduled_and_delayed_packets_really_arrive_later() {
    let events = successful_paths(false, RETX);
    for route in [
        "route 6 Deliver(0ns)",
        "route 6 Deliver(2ms)",
        "route 6 Drop",
    ] {
        assert!(events.contains(&(4, route.into())));
    }
    assert!(events.contains(&(6, "release 6".into())));
    assert!(events.contains(&(6, "receipt 1 [7, 70]".into())));
    assert!(events.contains(&(8, "receipt 2 [7, 70]".into())));
}

#[test]
fn the_default_stack_recovers_before_the_application_retries() {
    let events = successful_paths(true, turmoil_net::KernelConfig::default().retx_threshold);
    assert!(events.contains(&(4, "route 6 Drop".into())));
    assert!(events.contains(&(5, "receipt 1 [7, 70]".into())));
    assert!(!events.iter().any(|(_, e)| e.starts_with("timeout ")));
}

#[test]
fn every_send_includes_control_packets_and_retransmissions() {
    let packets = Cell::new(0);
    let choices = Cell::new(0);
    let routes = Cell::new(0);
    let report = Cases::fixed([REQUEST])
        .with(Config {
            limits: LIMITS,
            shrink: 0,
            ..Config::single()
        })
        .seed(SEED)
        .check(
            "all-packets",
            |&request| tcp::start(request, Scope::EverySend, true, RETX),
            |runtime| {
                let state = runtime.state();
                for event in &state.events {
                    match event {
                        sim::Event::Observed(s) if s.starts_with("packet ") => {
                            packets.set(packets.get() + 1)
                        }
                        sim::Event::RegisteredChoice { branches, .. } => {
                            assert_eq!(*branches, 3);
                            choices.set(choices.get() + 1);
                        }
                        sim::Event::Observed(s) if s.starts_with("route ") => {
                            routes.set(routes.get() + 1)
                        }
                        _ => {}
                    }
                }
                state
            },
        );
    assert_eq!(report.status, cases::Status::Failed);
    assert!(!report.interrupted);
    assert!(choices.get() > report.paths);
    assert_eq!(packets, choices);
    assert_eq!(packets, routes);
}

#[test]
fn missing_work_and_unexpected_errors_are_never_receipts() {
    let blocked = || sim::Runtime::new(std::future::pending());
    let none = Limits {
        paths: 0,
        samples: 0,
        steps: 32,
    };
    assert_eq!(
        measure(none, blocked, socket_failure).unwrap()["coverage"],
        "empty"
    );
    let stopped = measure(LIMITS, blocked, socket_failure).unwrap();
    assert_eq!(stopped["coverage"], "blocked");
    assert_eq!(stopped["finished"], 0);
    let error = || sim::Runtime::new(async { Err("fixture failed".into()) });
    assert!(measure(LIMITS, error, socket_failure).is_err());
}

#[test]
fn published_counts_match_a_fresh_run() {
    let actual = experiments().unwrap();
    let expected: Value = serde_json::from_str(include_str!("../raw/results.json")).unwrap();
    assert_eq!(actual["comparisons"], expected["comparisons"]);
    assert_eq!(actual["default_retx"], expected["default_retx"]);
    assert_eq!(actual["replay"], expected["replay"]);
    #[cfg(all(unix, target_pointer_width = "64"))]
    assert_eq!(actual, expected);
    #[cfg(not(unix))]
    assert_eq!(actual["filesystem"]["status"], "unsupported");
}
