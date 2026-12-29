use super::*;
use verificable::testing::{
    network::{MAX_FAULTS, MAX_PENDING, NetworkError},
    schedule::{Mismatch, Model},
};

struct Probe {
    react: fn(Event<()>, &mut Network<()>),
    faults: Vec<Fault>,
    finished: bool,
    events: Vec<(u64, Event<()>)>,
}

fn probe(react: fn(Event<()>, &mut Network<()>)) -> Simulation<Probe> {
    Simulation::new(Probe {
        react,
        faults: vec![Deliver(0)],
        finished: true,
        events: vec![],
    })
}

impl Protocol for Probe {
    type Payload = ();
    type Failure = ();

    fn faults(&self, _: Message<()>) -> Vec<Fault> {
        self.faults.clone()
    }

    fn on_event(&mut self, event: Event<()>, net: &mut Network<()>) -> Result<(), ()> {
        self.events.push((net.now(), event));
        (self.react)(event, net);
        Ok(())
    }

    fn finished(&self) -> bool {
        self.finished
    }
}

#[test]
fn lost_only_message_and_busy_timer_are_incomplete() {
    let blocked = || {
        let mut m = probe(|_, net| net.request(CLIENT, SERVER, A, ()));
        m.protocol.faults = vec![Drop];
        m.protocol.finished = false;
        m
    };
    let busy = || probe(|_, net| net.timer(CLIENT, A, 0));
    for (start, steps, outcome) in [
        (blocked as fn() -> _, 2, Outcome::Blocked),
        (busy, 256, Outcome::StepLimit),
    ] {
        let search = schedule::explore(start);
        assert!(!search.exhaustive());
        assert_eq!(search.paths, 0);
        let run = search.interrupted.unwrap();
        assert_eq!(run.trace.len(), steps);
        assert_eq!(run.outcome, outcome);
    }
    let prefix = schedule::run(&mut busy(), 3, 8);
    assert_eq!(prefix.outcome, Outcome::StepLimit);
    assert_eq!(
        schedule::replay(&mut busy(), &prefix.trace).outcome,
        Outcome::Diverged(Mismatch::Truncated)
    );
}

#[test]
fn timers_and_both_duplicate_deadlines_reject_overflow() {
    let start = |fault: Option<Fault>| {
        let mut m = probe(if fault.is_some() {
            |event, net| match event {
                Event::Start => net.timer(CLIENT, A, u64::MAX),
                _ => net.request(CLIENT, SERVER, A, ()),
            }
        } else {
            |event, net| match event {
                Event::Start => net.timer(CLIENT, A, u64::MAX),
                _ => net.timer(CLIENT, A, 1),
            }
        });
        m.protocol.faults = fault.into_iter().collect();
        m
    };
    for fault in [
        None,
        Some(Deliver(1)),
        Some(Duplicate(1, 0)),
        Some(Duplicate(0, 1)),
    ] {
        let mut m = start(fault);
        let run = schedule::run(&mut m, 0, 8);
        assert_eq!(
            run.outcome,
            Outcome::Failed(Failure::Network(NetworkError::TimeOverflow))
        );
        assert_eq!(m.now(), u64::MAX);
        assert_eq!(m.protocol.events.len(), 2);
        assert_eq!(
            schedule::replay(&mut start(fault), &run.trace).outcome,
            run.outcome
        );
    }
}

#[test]
fn maximum_queue_drains_and_an_extra_copy_fails() {
    let mut full = probe(|event, net| {
        if event == Event::Start {
            for _ in 0..MAX_PENDING {
                net.timer(CLIENT, A, 1);
            }
        }
    });
    let run = schedule::run(&mut full, 9, MAX_PENDING + 1);
    assert_eq!(run.outcome, Outcome::Complete);
    assert_eq!(run.trace[1].runnable.len(), MAX_PENDING);
    assert_eq!(full.protocol.events.len(), MAX_PENDING + 1);
    let mut overflow = probe(|_, net| {
        for _ in 1..MAX_PENDING {
            net.timer(CLIENT, A, 1);
        }
        net.request(CLIENT, SERVER, A, ());
    });
    overflow.protocol.faults = vec![Duplicate(0, 0)];
    assert_eq!(
        schedule::run(&mut overflow, 0, 3).outcome,
        Outcome::Failed(Failure::Network(NetworkError::QueueFull))
    );
}

#[test]
fn invalid_fault_sets_and_stale_steps_cannot_complete() {
    for faults in [vec![], vec![Drop; MAX_FAULTS + 1]] {
        let mut m = probe(|_, net| net.request(CLIENT, SERVER, A, ()));
        m.protocol.faults = faults;
        let start = m.runnable().unwrap()[0];
        m.step(start).unwrap();
        assert_eq!(
            m.step(start),
            Err(Failure::Network(NetworkError::InvalidChoice))
        );
        assert_eq!(
            schedule::run(&mut m, 0, 3).outcome,
            Outcome::Failed(Failure::Network(NetworkError::InvalidFaults))
        );
    }
}

#[test]
fn a_directed_cut_drops_sends_and_does_not_merge_reverse_attempt_numbers() {
    let mut m = probe(|event, net| match event {
        Event::Start => {
            net.link(CLIENT, SERVER, false, 0);
            net.timer(CLIENT, A, 1);
            net.link(CLIENT, SERVER, true, 2);
            net.timer(CLIENT, B, 3);
        }
        Event::Timer { token, .. } => {
            net.request(CLIENT, SERVER, A, ());
            if token == A {
                net.request(SERVER, CLIENT, A, ());
            }
        }
        Event::Message(_) => {}
    });
    let run = schedule::run(&mut m, 0, 16);
    assert_eq!(run.outcome, Outcome::Complete);
    assert!(run.trace.iter().any(|d| d.chosen.at == 1
        && matches!(d.chosen.action,
        Action::Disconnected { message, in_flight: false } if message.from == CLIENT)));
    let arrivals: Vec<_> = m
        .protocol
        .events
        .iter()
        .filter_map(|&(t, e)| match e {
            Event::Message(m) => Some((t, m.from, m.to, m.attempt)),
            _ => None,
        })
        .collect();
    assert_eq!(arrivals, [(1, SERVER, CLIENT, 1), (3, CLIENT, SERVER, 2)]);
}

#[test]
fn a_link_cut_tied_with_arrival_can_win_or_lose() {
    let start = || {
        let mut m = probe(|event, net| {
            if event == Event::Start {
                net.request(CLIENT, SERVER, A, ());
                net.link(CLIENT, SERVER, false, 1);
            }
        });
        m.protocol.faults = vec![Deliver(1)];
        m
    };
    let mut deliveries = vec![];
    let search = schedule::explore_with(start, |m, run| {
        assert_eq!(run.outcome, Outcome::Complete);
        assert_eq!(m.now(), 1);
        assert_eq!(schedule::replay(&mut start(), &run.trace), *run);
        deliveries.push(m.protocol.events.len() - 1);
    });
    assert!(search.exhaustive());
    deliveries.sort();
    assert_eq!(deliveries, [0, 1]);
}

#[test]
fn response_to_a_response_is_a_model_error() {
    let mut m = probe(|event, net| match event {
        Event::Start => net.request(CLIENT, SERVER, A, ()),
        Event::Message(m) => net.respond(m, ()),
        Event::Timer { .. } => unreachable!(),
    });
    assert_eq!(
        schedule::run(&mut m, 0, 10).outcome,
        Outcome::Failed(Failure::Network(NetworkError::InvalidResponse))
    );
}

#[test]
fn ten_thousand_relative_timers_advance_exactly_once_each() {
    const END: u64 = 10_000;
    let start = || {
        probe(|_, net| {
            if net.now() < END {
                net.timer(CLIENT, net.now() + 1, 1);
            }
        })
    };
    let mut model = start();
    let run = schedule::run(&mut model, 0, END as usize + 1);
    assert_eq!(run.outcome, Outcome::Complete);
    assert_eq!(model.now(), END);
    assert!(run.trace.iter().map(|d| d.chosen.at).eq(0..=END));
    let replay = schedule::replay(&mut start(), &run.trace);
    assert_eq!(replay.trace, run.trace);
    assert_eq!(replay.outcome, run.outcome);
}
