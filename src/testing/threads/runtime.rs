//! Compiled with the transformed worker. Only pause() can suspend a call.
#![allow(dead_code)]
mod harness {
    pub mod choices;
}
mod schedule;
mod wire;

use schedule::{Model, Run};
use std::{
    cell::Cell,
    collections::BTreeMap,
    future::{Future, poll_fn},
    panic::{AssertUnwindSafe, catch_unwind},
    pin::Pin,
    rc::Rc,
    task::{Context, Poll, Waker},
};
use wire::{OUTCOMES, Step, decode, encode};

include!("subject.rs");

async fn pause(site: &Cell<usize>, id: usize) {
    site.set(id);
    let mut first = true;
    poll_fn(|_| {
        if std::mem::take(&mut first) {
            Poll::Pending
        } else {
            Poll::Ready(())
        }
    })
    .await;
}

type Call = Pin<Box<dyn Future<Output = bool>>>;

struct State {
    value: Shared,
    site: Cell<usize>,
}

struct Threads {
    state: Rc<State>,
    calls: Vec<Call>,
    sites: Vec<usize>,
    results: Vec<Option<bool>>,
}

impl Threads {
    fn new(state: Rc<State>, calls: Vec<Call>) -> Self {
        let n = calls.len();
        let mut model = Self {
            state,
            calls,
            sites: vec![0; n],
            results: vec![None; n],
        };
        // Stop just before the first shared operation in each call.
        for i in 0..n {
            model.poll(i);
        }
        model
    }

    fn poll(&mut self, i: usize) {
        let mut cx = Context::from_waker(Waker::noop());
        match self.calls[i].as_mut().poll(&mut cx) {
            Poll::Pending => self.sites[i] = self.state.site.get(),
            Poll::Ready(result) => self.results[i] = Some(result),
        }
    }
}

impl Model for Threads {
    type Id = Step;
    type Failure = ();

    fn runnable(&self) -> Option<Vec<Step>> {
        let mut ready = Vec::new();
        for (thread, result) in self.results.iter().enumerate() {
            if result.is_none() {
                ready.push(Step {
                    thread,
                    site: self.sites[thread],
                });
            }
        }
        (!ready.is_empty()).then_some(ready)
    }

    fn step(&mut self, id: Step) -> Result<(), ()> {
        catch_unwind(AssertUnwindSafe(|| self.poll(id.thread))).map_err(|_| ())
    }
}

fn main() {
    // A panic after a decision is a failed path. Keep the protocol separate
    // from the panic hook's stderr.
    std::panic::set_hook(Box::new(|_| {}));
    let mut groups = BTreeMap::new();
    let mut observe = |model: &Threads, run: &Run<Step, ()>| {
        let code = OUTCOMES.iter().position(|s| *s == run.outcome).unwrap();
        let key = (code, read(&model.state.value), model.results.clone());
        let entry = groups
            .entry(key)
            .or_insert_with(|| (0usize, run.seed, encode(&run.trace)));
        entry.0 += 1;
    };
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap();
    if mode == "explore" {
        let seed = args.next().unwrap().parse::<u64>().unwrap();
        let search = schedule::explore_seeded(seed, start, &mut observe);
        println!(
            "[{},{},{}]",
            search.paths,
            search.samples,
            search.exhaustive()
        );
    } else {
        let mut model = start();
        let run = if mode == "replay" {
            let token = std::fs::read_to_string("trace").unwrap();
            schedule::replay(&mut model, &decode(&token).unwrap())
        } else {
            schedule::run(&mut model, mode.parse::<u64>().unwrap(), schedule::STEPS)
        };
        observe(&model, &run);
    }
    for ((code, value, results), (count, seed, token)) in groups {
        let seed = seed.map_or_else(|| "null".to_owned(), |n| n.to_string());
        let returns: Vec<_> = results
            .iter()
            .map(|v| match v {
                Some(true) => "true",
                Some(false) => "false",
                None => "null",
            })
            .collect();
        println!(
            r#"[{count},{code},{value},[{}],{seed},"{token}"]"#,
            returns.join(",")
        );
    }
}
