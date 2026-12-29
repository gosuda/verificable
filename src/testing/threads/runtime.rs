//! Compiled with the transformed worker. Only pause() can suspend a call.
#![allow(dead_code)]
mod harness {
    pub mod choices;
}
mod schedule;
mod wire;

use schedule::{Limits, Model, Run};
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

thread_local! {
    static IN_WORKER: Cell<bool> = const { Cell::new(false) };
}

struct State {
    value: Shared,
    site: Cell<usize>,
}

struct Threads {
    state: Rc<State>,
    calls: Vec<Call>,
    sites: Vec<usize>,
    results: Vec<Option<bool>>,
    snapshots: Option<Vec<String>>,
}

impl Threads {
    fn new(state: Rc<State>, calls: Vec<Call>) -> Self {
        let n = calls.len();
        Self {
            state,
            calls,
            sites: vec![0; n],
            results: vec![None; n],
            snapshots: None,
        }
    }

    fn poll(&mut self, i: usize) -> Result<(), ()> {
        let mut cx = Context::from_waker(Waker::noop());
        let call = self.calls[i].as_mut();
        IN_WORKER.set(true);
        let progress = catch_unwind(AssertUnwindSafe(|| call.poll(&mut cx)));
        IN_WORKER.set(false);
        match progress.map_err(|_| ())? {
            Poll::Pending => self.sites[i] = self.state.site.get(),
            Poll::Ready(result) => self.results[i] = Some(result),
        }
        Ok(())
    }

    fn observe(&mut self) {
        if let Some(states) = &mut self.snapshots {
            states.push(format!(
                "[{},[{}]]",
                read(&self.state.value),
                returns(&self.results)
            ));
        }
    }
}

impl Model for Threads {
    type Id = Step;
    type Failure = ();

    fn prepare(&mut self) -> Result<(), ()> {
        // Stop just before the first shared operation in each call.
        let result = (0..self.calls.len()).try_for_each(|i| self.poll(i));
        self.observe();
        result
    }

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
        let result = self.poll(id.thread);
        self.observe();
        result
    }
}

fn returns(results: &[Option<bool>]) -> String {
    results
        .iter()
        .map(|v| match v {
            Some(true) => "true",
            Some(false) => "false",
            None => "null",
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn code(run: &Run<Step, ()>) -> usize {
    OUTCOMES.iter().position(|s| *s == run.outcome).unwrap()
}

fn seed_text(seed: Option<u64>) -> String {
    seed.map_or_else(|| "null".to_owned(), |n| n.to_string())
}

fn batch() {
    let mut remaining = 1_000_000usize;
    let mut emit = |model: &Threads, path: &Run<Step, ()>| {
        let states = model.snapshots.as_ref().unwrap();
        remaining = remaining
            .checked_sub(states.len() * model.calls.len())
            .expect("thread batch exceeds one million observed call results");
        println!(
            r#"[{},{},"{}",[{}]]"#,
            code(path),
            seed_text(path.seed),
            encode(&path.trace),
            states.join(",")
        );
    };
    for line in std::fs::read_to_string("requests").unwrap().lines() {
        let mut fields = line.split_ascii_whitespace();
        let mode = fields.next().unwrap();
        let seed = fields.next().unwrap().parse::<u64>().unwrap();
        let mut size = || fields.next().unwrap().parse::<usize>().unwrap();
        let limits = Limits {
            paths: size(),
            samples: size(),
            steps: size(),
        };
        let initial = fields.next().unwrap().parse().unwrap();
        let amounts: Vec<_> = fields.map(|s| s.parse().unwrap()).collect();
        let fresh = || {
            let mut model = configured(initial, &amounts);
            model.snapshots = Some(Vec::new());
            model
        };
        if mode == "search" {
            let result = schedule::explore_bounded(seed, limits, fresh, &mut emit);
            println!(
                "end [{},{},{}]",
                result.paths, result.samples, result.truncated
            );
        } else {
            let mut model = fresh();
            let path = if mode == "run" {
                schedule::run(&mut model, seed, limits.steps)
            } else {
                schedule::replay(&mut model, &decode(mode).unwrap())
            };
            emit(&model, &path);
        }
    }
}

fn main() {
    // Worker panics travel in the report. Keep diagnostics for tool errors.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        if !IN_WORKER.get() {
            hook(info);
        }
    }));
    let mut args = std::env::args().skip(1);
    let mode = args.next().unwrap();
    if mode == "batch" {
        return batch();
    }
    let mut groups = BTreeMap::new();
    let mut observe = |model: &Threads, run: &Run<Step, ()>| {
        let key = (code(run), read(&model.state.value), model.results.clone());
        let entry = groups
            .entry(key)
            .or_insert_with(|| (0usize, run.seed, encode(&run.trace)));
        entry.0 += 1;
    };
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
        println!(
            r#"[{count},{code},{value},[{}],{},"{token}"]"#,
            returns(&results),
            seed_text(seed)
        );
    }
}
