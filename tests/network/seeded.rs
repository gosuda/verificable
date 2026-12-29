use super::*;
use std::collections::BTreeSet;
use verificable::testing::schedule::Mismatch;

/// One observation window. Loss is allowed, spurious packets are not.
#[derive(Debug, PartialEq, Eq)]
struct Traffic {
    count: u32,
    window_closed: bool,
    received: Vec<(u64, Message<u32>)>,
}

fn traffic(count: u32) -> Simulation<Traffic> {
    Simulation::new(Traffic {
        count,
        window_closed: false,
        received: vec![],
    })
}

impl Protocol for Traffic {
    type Payload = u32;
    type Failure = ();

    fn on_event(&mut self, event: Event<u32>, net: &mut Network<u32>) -> Result<(), ()> {
        match event {
            Event::Start => {
                for payload in 1..=self.count {
                    net.request(CLIENT, SERVER, u64::from(payload), payload);
                }
                net.timer(CLIENT, 0, 5);
            }
            Event::Message(m) => {
                assert!(!self.window_closed);
                assert_eq!(m.id, u64::from(m.payload));
                self.received.push((net.now(), m));
                if m.direction == Request {
                    net.respond(m, m.payload);
                }
            }
            Event::Timer { .. } => self.window_closed = true,
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        self.window_closed
    }
}

#[test]
fn default_search_covers_both_legs_and_delivers_every_scheduled_copy() {
    let mut faults = BTreeSet::new();
    let found = schedule::explore_with(
        || traffic(1),
        |model, path| {
            assert_eq!(path.outcome, Outcome::Complete);
            assert_eq!(model.now(), 5);
            let mut expected = Vec::new();
            for d in &path.trace {
                if let Action::Send(m, fault) = d.chosen.action {
                    faults.insert((m.direction, fault));
                    let mut arrival = |delay| expected.push((d.chosen.at + delay, m));
                    match fault {
                        Drop => {}
                        Deliver(t) => arrival(t),
                        Duplicate(a, b) => {
                            arrival(a);
                            arrival(b);
                        }
                    }
                }
            }
            expected.sort();
            let mut actual = model.protocol.received.clone();
            actual.sort();
            assert_eq!(expected, actual);
        },
    );
    assert!(found.exhaustive());
    assert_eq!((found.seed, found.paths, found.failures), (0, 32, 0));
    for leg in [Request, Response] {
        for fault in [Deliver(0), Deliver(2), Drop, Duplicate(0, 1)] {
            assert!(faults.contains(&(leg, fault)));
        }
    }
}

#[test]
fn random_search_seed_reproduces_all_sampled_schedules_and_faults() {
    let sample = |seed| {
        let mut samples = vec![];
        let found = schedule::explore_seeded(
            seed,
            || traffic(3),
            |model, path| {
                if path.seed.is_some() {
                    samples.push((path.clone(), model.protocol.received.clone()));
                }
            },
        );
        assert!(!found.exhaustive());
        assert!(found.interrupted.is_none());
        assert_eq!((found.paths, found.samples, found.failures), (4224, 128, 0));
        assert_eq!(samples.len(), 126);
        (found, samples)
    };
    let seed = Seed::Random.resolve();
    let (search, samples) = sample(seed);
    assert_eq!(search.seed, seed);
    let (same, repeated) = sample(search.seed);
    assert_eq!(same, search);
    assert_eq!(repeated, samples);
    println!(
        "search seed {} reproduced {} seeded paths",
        search.seed,
        samples.len()
    );
    for (path, received) in samples {
        let mut direct = traffic(3);
        assert_eq!(schedule::run(&mut direct, path.seed.unwrap(), 256), path);
        let mut fresh = traffic(3);
        let replay = schedule::replay(&mut fresh, &path.trace);
        assert_eq!(replay.seed, None);
        assert_eq!(replay.trace, path.trace);
        assert_eq!(replay.outcome, Outcome::Complete);
        assert_eq!(fresh.protocol.received, received);
    }
}

#[test]
fn replay_rejects_edited_faults_times_messages_and_path_ends() {
    let seed = u64::MAX;
    let path = schedule::run(&mut traffic(1), seed, 32);
    assert_eq!(path.seed, Some(seed));
    assert_eq!(path, schedule::run(&mut traffic(1), Seed::Fixed(seed), 32));
    let trace = path.trace;
    let reject = |edited: Vec<_>, at, mismatch| {
        let run = schedule::replay(&mut traffic(1), &edited);
        assert_eq!(run.seed, None);
        assert_eq!(run.outcome, Outcome::Diverged(mismatch));
        assert_eq!(run.trace, trace[..at]);
    };
    let mut missing_fault = trace.clone();
    missing_fault[1].runnable.pop();
    reject(missing_fault, 1, Mismatch::RunnableChanged);

    let mut changed = trace.clone();
    let Action::Send(m, fault) = changed[1].chosen.action else {
        panic!()
    };
    changed[1].chosen.action = Action::Send(Message { payload: 99, ..m }, fault);
    reject(changed, 1, Mismatch::NotRunnable);

    let mut delayed = trace.clone();
    delayed[1].chosen.at = 1;
    reject(delayed, 1, Mismatch::NotRunnable);
    reject(trace[..2].to_vec(), 2, Mismatch::Truncated);
    let mut extra = trace.clone();
    extra.push(trace[0].clone());
    reject(extra, trace.len(), Mismatch::Trailing);

    let changed_policy = schedule::run(&mut refunds(Scenario::LostReply, Idempotent), 0, 32);
    let run = schedule::replay(
        &mut refunds(Scenario::LateReply, Idempotent),
        &changed_policy.trace,
    );
    assert_eq!(run.outcome, Outcome::Diverged(Mismatch::RunnableChanged));
    assert_eq!(run.trace, changed_policy.trace[..3]);
}
