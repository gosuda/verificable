//! Two logical refunds on a virtual network. A's first reply is lost, its
//! second is late, and a timeout retries the same ID. B can reach the server
//! before either copy of A. The Lean refund model accepts zero when it fits.
use serde_json::{Value, json};
use std::error::Error;
use verificable::testing::{
    network::{
        Action, Choice, Direction, Event, Failure, Fault, Message, Network, Protocol, Simulation,
    },
    schedule::{self, Decision, Limits, Mismatch, Model, Outcome, Run},
};

type Input = (u64, u64, u64);
type Result<T, E = Box<dyn Error>> = std::result::Result<T, E>;
type Path = Run<Choice<Body>, Failure<&'static str>>;
const A: u64 = 1;
const B: u64 = 2;
const SERVER: u32 = 0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Body {
    Refund(u64),
    Reply(bool),
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Case {
    Idempotent,
    PerDelivery,
    LostReplies,
}

#[derive(Clone, Copy)]
struct Refunds {
    initial: u64,
    amounts: [u64; 2],
    balance: u64,
    approved: u64,
    decisions: [Option<bool>; 2],
    receipts: [Option<bool>; 2],
    arrivals: [u8; 2],
    replies: [u8; 2],
    first: Option<usize>,
    retried: bool,
    case: Case,
}

impl Refunds {
    fn apply(&mut self, i: usize, amount: u64) -> Result<bool, &'static str> {
        if self.case != Case::PerDelivery
            && let Some(prior) = self.decisions[i]
        {
            return Ok(prior);
        }
        let remaining = self.balance.checked_sub(amount);
        if let Some(balance) = remaining {
            self.approved = self
                .approved
                .checked_add(amount)
                .ok_or("approval overflow")?;
            self.balance = balance;
        }
        self.decisions[i] = Some(remaining.is_some());
        Ok(remaining.is_some())
    }

    /// Recompute the serial policy from first arrivals alone. Declines count
    /// as finished decisions and outstanding replies remain unknown.
    fn check(&self) -> Result<(), &'static str> {
        let mut total = 0u128;
        let mut expected = [None; 2];
        if let Some(first) = self.first {
            for i in [first, 1 - first] {
                if self.arrivals[i] != 0 {
                    let candidate = total + u128::from(self.amounts[i]);
                    let fits = candidate <= u128::from(self.initial);
                    expected[i] = Some(fits);
                    if fits {
                        total = candidate;
                    }
                }
            }
        }
        if total != u128::from(self.approved)
            || total + u128::from(self.balance) != u128::from(self.initial)
        {
            return Err("balance or approved total differs from one debit per ID");
        }
        if self.decisions != expected
            || (0..2).any(|i| self.receipts[i].is_some() && self.receipts[i] != expected[i])
        {
            return Err("wrong decision for refund ID");
        }
        Ok(())
    }

    fn snapshot(&self, tick: u64) -> Value {
        let buyer = |i: usize| {
            json!({
                "approved": self.decisions[i], "receipt": self.receipts[i],
                "arrivals": self.arrivals[i], "replies": self.replies[i]
            })
        };
        json!({"tick": tick, "balance": self.balance, "approved": self.approved,
            "A": buyer(0), "B": buyer(1), "retried": self.retried})
    }
}

impl Protocol for Refunds {
    type Payload = Body;
    type Failure = &'static str;

    fn faults(&self, m: Message<Body>) -> Vec<Fault> {
        use Fault::*;
        match (m.direction, m.id, m.attempt) {
            (Direction::Request, A, 1) => vec![Duplicate(0, 3), Duplicate(1, 3), Duplicate(2, 3)],
            (Direction::Request, B, 1) => vec![Deliver(1)],
            (Direction::Response, A, _) if self.case == Case::LostReplies => vec![Drop],
            (Direction::Response, A, 1) if self.arrivals[0] == 1 => vec![Drop],
            (Direction::Response, A, 1) => vec![Deliver(4)],
            _ => vec![Deliver(0)],
        }
    }

    fn on_event(
        &mut self,
        event: Event<Body>,
        net: &mut Network<Body>,
    ) -> Result<(), Self::Failure> {
        match event {
            Event::Start => {
                net.request(1, SERVER, A, Body::Refund(self.amounts[0]));
                net.request(2, SERVER, B, Body::Refund(self.amounts[1]));
                net.timer(1, A, 5);
            }
            Event::Timer { node: 1, token: A } => {
                if self.receipts[0].is_none() {
                    self.retried = true;
                    net.request(1, SERVER, A, Body::Refund(self.amounts[0]));
                }
            }
            Event::Timer { .. } => return Err("unexpected timer"),
            Event::Message(m) => {
                let i = match m.id {
                    A => 0,
                    B => 1,
                    _ => return Err("unknown refund ID"),
                };
                let client = m.id as u32;
                match (m.direction, m.payload, m.from, m.to) {
                    (Direction::Request, Body::Refund(amount), from, SERVER)
                        if from == client && amount == self.amounts[i] =>
                    {
                        self.first.get_or_insert(i);
                        self.arrivals[i] += 1;
                        net.respond(m, Body::Reply(self.apply(i, amount)?));
                    }
                    (Direction::Response, Body::Reply(ok), SERVER, to) if to == client => {
                        self.replies[i] += 1;
                        self.receipts[i] = Some(ok);
                    }
                    _ => return Err("incorrect refund route or payload"),
                }
            }
        }
        self.check()
    }

    fn finished(&self) -> bool {
        self.receipts.iter().all(Option::is_some)
    }
}

struct Observed {
    simulation: Simulation<Refunds>,
    states: Vec<(u64, Refunds)>,
}

impl Observed {
    fn new((initial, a, b): Input, case: Case) -> Self {
        let refunds = Refunds {
            initial,
            amounts: [a, b],
            balance: initial,
            approved: 0,
            decisions: [None; 2],
            receipts: [None; 2],
            first: None,
            arrivals: [0; 2],
            replies: [0; 2],
            retried: false,
            case,
        };
        Self {
            simulation: Simulation::new(refunds),
            states: vec![(0, refunds)],
        }
    }
}

impl Model for Observed {
    type Id = Choice<Body>;
    type Failure = Failure<&'static str>;

    fn runnable(&self) -> Option<Vec<Self::Id>> {
        self.simulation.runnable()
    }

    fn step(&mut self, id: Self::Id) -> Result<(), Self::Failure> {
        let result = self.simulation.step(id);
        self.states
            .push((self.simulation.now(), self.simulation.protocol));
        result
    }
}

/// Packet fields are direction, sender, receiver, logical ID, attempt and body.
/// A send lists its delivery delays. No delays means loss, two means duplication.
fn encode(c: &Choice<Body>) -> Value {
    let packet = |m: Message<Body>| {
        let (kind, body) = match m.payload {
            Body::Refund(n) => ("request", json!(n)),
            Body::Reply(ok) => ("response", json!(ok)),
        };
        json!([kind, m.from, m.to, m.id, m.attempt, body])
    };
    let action = match c.action {
        Action::Dispatch(Event::Start) => json!(["start"]),
        Action::Dispatch(Event::Timer { node, token }) => json!(["timeout", node, token]),
        Action::Dispatch(Event::Message(m)) => json!(["receive", packet(m)]),
        Action::Send(m, fault) => {
            let delays = match fault {
                Fault::Drop => json!([]),
                Fault::Deliver(a) => json!([a]),
                Fault::Duplicate(a, b) => json!([a, b]),
            };
            json!(["send", packet(m), delays])
        }
        other => json!(["unexpected", format!("{other:?}")]),
    };
    json!({"at": c.at, "serial": c.serial, "action": action})
}

fn decode(c: &Value) -> Result<Choice<Body>> {
    let a = &c["action"];
    let packet = || -> Result<Message<Body>> {
        let (tag, from, to, id, attempt, body): (String, u32, u32, u64, u64, Value) =
            serde_json::from_value(a[1].clone())?;
        let (direction, payload) = match tag.as_str() {
            "request" => (
                Direction::Request,
                Body::Refund(serde_json::from_value(body)?),
            ),
            "response" => (
                Direction::Response,
                Body::Reply(serde_json::from_value(body)?),
            ),
            _ => return Err("unknown packet kind".into()),
        };
        Ok(Message {
            direction,
            from,
            to,
            id,
            attempt,
            payload,
        })
    };
    let action = match a[0].as_str() {
        Some("start") => Action::Dispatch(Event::Start),
        Some("timeout") => Action::Dispatch(Event::Timer {
            node: serde_json::from_value(a[1].clone())?,
            token: serde_json::from_value(a[2].clone())?,
        }),
        Some("receive") => Action::Dispatch(Event::Message(packet()?)),
        Some("send") => {
            let delays: Vec<u64> = serde_json::from_value(a[2].clone())?;
            let fault = match delays.as_slice() {
                [] => Fault::Drop,
                [a] => Fault::Deliver(*a),
                [a, b] => Fault::Duplicate(*a, *b),
                _ => return Err("invalid delivery count".into()),
            };
            Action::Send(packet()?, fault)
        }
        _ => return Err("unknown network action".into()),
    };
    Ok(Choice {
        at: c["at"].as_u64().ok_or("missing tick")?,
        serial: c["serial"].as_u64().ok_or("missing event serial")?,
        action,
    })
}

fn outcome(path: &Path) -> String {
    match &path.outcome {
        Outcome::Complete => "complete".into(),
        Outcome::Blocked => "blocked".into(),
        Outcome::StepLimit => "step_limit".into(),
        Outcome::Failed(Failure::Protocol(reason)) => format!("failed: {reason}"),
        Outcome::Failed(Failure::Network(error)) => format!("network: {error:?}"),
        Outcome::Diverged(error) => format!("diverged: {error:?}"),
    }
}

fn record(model: &Observed, path: &Path, seed: u64, steps: usize) -> Value {
    let app = model.simulation.protocol;
    let trace: Vec<_> = path
        .trace
        .iter()
        .map(|d| {
            json!({
                "runnable": d.runnable.iter().map(encode).collect::<Vec<_>>(),
                "chosen": encode(&d.chosen)
            })
        })
        .collect();
    let states: Vec<_> = model
        .states
        .iter()
        .map(|(t, app)| app.snapshot(*t))
        .collect();
    json!({
        "input": [app.initial, app.amounts[0], app.amounts[1]], "seed": seed,
        "model": match app.case {
            Case::Idempotent => "idempotent",
            Case::PerDelivery => "per_delivery",
            Case::LostReplies => "lost_replies",
        },
        "step_limit": steps, "trace": trace, "states": states, "outcome": outcome(path)
    })
}

fn search(input: Input, seed: u64, limits: Limits, case: Case) -> Value {
    #[derive(PartialEq, Eq, PartialOrd, Ord)]
    enum Priority {
        Systematic,
        Sample,
        Interrupted,
        Failure,
    }
    let mut example = Value::Null;
    let mut best = None;
    let found = schedule::explore_bounded(
        seed,
        limits,
        || Observed::new(input, case),
        |model, path| {
            let priority = match path.outcome {
                Outcome::Complete if path.seed.is_some() => Priority::Sample,
                Outcome::Complete => Priority::Systematic,
                Outcome::Failed(_) => Priority::Failure,
                _ => Priority::Interrupted,
            };
            if best.as_ref().is_none_or(|old| priority > *old) {
                example = record(model, path, seed, limits.steps);
                best = Some(priority);
            }
        },
    );
    let interrupted = if example.is_null() {
        Some("no_path_budget".to_owned())
    } else {
        found.interrupted.as_ref().map(outcome)
    };
    json!({
        "paths": found.paths, "samples": found.samples, "failures": found.failures,
        "exhaustive": found.exhaustive(), "interrupted": interrupted, "record": example,
    })
}

/// Retain the first failure or interruption. For successful searches, prefer
/// a seeded sample when available so different seeds can show different paths.
/// With no path or sample budget, `record` is null. Otherwise `states[0]` is
/// the initial observation and `states[i + 1]` follows `trace[i].chosen`.
pub fn explore(input: Input, seed: u64, limits: Limits) -> Result<Value> {
    Ok(search(input, seed, limits, Case::Idempotent))
}

/// Check the recorded choices and observations without drawing a seed.
/// A matching failure or interruption also returns Ok. Inspect `outcome` for
/// the verdict. The caller can compare `seed` and `step_limit` with its own
/// search settings independently of this path check.
pub fn replay(input: Input, saved: &Value) -> Result<()> {
    if saved["input"] != json!(input) {
        return Err("network input changed".into());
    }
    let seed = saved["seed"].as_u64().ok_or("missing network seed")?;
    let steps: usize = serde_json::from_value(saved["step_limit"].clone())?;
    let case = match saved["model"].as_str() {
        Some("idempotent") => Case::Idempotent,
        Some("per_delivery") => Case::PerDelivery,
        Some("lost_replies") => Case::LostReplies,
        _ => return Err("unknown refund implementation".into()),
    };
    let choices = saved["trace"].as_array().ok_or("missing network trace")?;
    if choices.len() > steps {
        return Err("network trace exceeds recorded step limit".into());
    }
    let mut trace = Vec::new();
    for d in choices {
        trace.push(Decision {
            runnable: d["runnable"]
                .as_array()
                .ok_or("missing runnable set")?
                .iter()
                .map(decode)
                .collect::<Result<Vec<_>>>()?,
            chosen: decode(&d["chosen"])?,
        });
    }
    let mut model = Observed::new(input, case);
    let mut path = schedule::replay(&mut model, &trace);
    match path.outcome {
        Outcome::Diverged(Mismatch::Truncated)
            if saved["outcome"] == "step_limit" && path.trace.len() == steps =>
        {
            path.outcome = Outcome::StepLimit;
        }
        Outcome::Diverged(reason) => {
            return Err(format!("network replay diverged: {reason:?}").into());
        }
        _ => {}
    }
    if record(&model, &path, seed, steps) != *saved {
        return Err("network decisions, observations or outcome changed".into());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(input: Input, record: &Value) {
        let saved = serde_json::from_str(&record.to_string()).unwrap();
        replay(input, &saved).unwrap();
    }

    #[test]
    fn either_buyer_can_win_and_a_late_reply_cannot_change_the_decision() {
        let input = (10_000, 7_000, 7_000);
        let mut wins = [0; 2];
        let found = schedule::explore_with(
            || Observed::new(input, Case::Idempotent),
            |model, path| {
                assert_eq!(path.outcome, Outcome::Complete);
                let app = model.simulation.protocol;
                assert_eq!((app.balance, app.approved), (3_000, 7_000));
                assert_eq!(app.arrivals, [3, 1]);
                assert_eq!(app.replies, [2, 1]);
                assert_eq!(app.receipts, app.decisions);
                assert!(app.retried);
                match app.receipts {
                    [Some(true), Some(false)] => wins[0] += 1,
                    [Some(false), Some(true)] => wins[1] += 1,
                    _ => panic!("expected exactly one approval"),
                }
                let saved = record(model, path, 0, 16);
                let ticks: Vec<_> = saved["trace"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .filter_map(|d| {
                        let a = &d["chosen"]["action"];
                        (a[0] == "receive" && a[1][0] == "response" && a[1][3] == A).then(|| {
                            (
                                a[1][4].as_u64().unwrap(),
                                d["chosen"]["at"].as_u64().unwrap(),
                            )
                        })
                    })
                    .collect();
                assert_eq!(ticks, [(2, 5), (1, 7)]);
                roundtrip(input, &saved);
            },
        );
        assert!(found.exhaustive());
        assert_eq!(wins, [2, 3]);
    }

    #[test]
    fn zero_max_and_legitimate_declines_have_explicit_receipts() {
        let max = u64::MAX;
        for (input, a, b, paid) in [
            ((0, 0, 0), true, true, 0),
            ((0, max, 1), false, false, 0),
            ((max, max, 0), true, true, max),
            ((max, max, max), true, false, max),
            ((max, max - 1, 1), true, true, max),
            ((1, max, 1), false, true, 1),
        ] {
            let result = explore(input, max, Limits::default()).unwrap();
            assert_eq!(result["paths"], 5);
            assert_eq!(result["failures"], 0);
            assert_eq!(result["exhaustive"], true);
            assert!(result["interrupted"].is_null());
            let saved = &result["record"];
            assert_eq!(saved["seed"], max);
            assert_eq!(saved["outcome"], "complete");
            let end = &saved["states"][16];
            assert_eq!(end["approved"], paid);
            assert_eq!(end["balance"], input.0 - paid);
            assert_eq!(end["A"]["receipt"], a);
            assert_eq!(end["B"]["receipt"], b);
            roundtrip(input, saved);
        }
    }

    #[test]
    fn per_delivery_replays_the_actual_second_charge_or_changed_receipt() {
        let input = (10_000, 3_000, 2_000);
        let limits = Limits::default();
        let good = explore(input, 0, limits).unwrap();
        assert_eq!(good["record"]["states"][16]["balance"], 5_000);
        let bad = search(input, 0, limits, Case::PerDelivery);
        assert_eq!(bad["failures"], 5);
        let saved = &bad["record"];
        assert_eq!(saved["states"][9]["tick"], 3);
        assert_eq!(saved["states"][9]["balance"], 2_000);
        assert_eq!(saved["states"][9]["approved"], 8_000);
        assert_eq!(
            saved["outcome"],
            "failed: balance or approved total differs from one debit per ID"
        );
        roundtrip(input, saved);
        let input = (10_000, 7_000, 7_000);
        let changed = search(input, 0, limits, Case::PerDelivery);
        assert_eq!(changed["failures"], 2);
        assert_eq!(
            changed["record"]["outcome"],
            "failed: wrong decision for refund ID"
        );
        roundtrip(input, &changed["record"]);
    }

    #[test]
    fn a_decline_is_final_but_an_unanswered_request_is_blocked() {
        let input = (1, 2, 3);
        let declined = explore(input, 0, Limits::default()).unwrap();
        assert_eq!(declined["record"]["states"][16]["A"]["receipt"], false);
        let missing = search(input, 0, Limits::default(), Case::LostReplies);
        assert_eq!(missing["paths"], 0);
        assert_eq!(missing["exhaustive"], false);
        assert_eq!(missing["interrupted"], "blocked");
        let saved = &missing["record"];
        let end = saved["states"].as_array().unwrap().last().unwrap();
        assert_eq!(end["balance"], 1);
        assert_eq!(end["A"]["approved"], false);
        assert_eq!(end["A"]["arrivals"], 3);
        assert!(end["A"]["receipt"].is_null());
        assert_eq!(saved["outcome"], "blocked");
        roundtrip(input, saved);
    }

    #[test]
    fn budget_interruptions_keep_the_exact_prefix_and_never_claim_success() {
        let input = (1, 2, 3);
        for steps in 0..16 {
            let result = explore(
                input,
                9,
                Limits {
                    steps,
                    ..Limits::default()
                },
            )
            .unwrap();
            assert_eq!(result["interrupted"], "step_limit");
            assert_eq!(result["paths"], 0);
            assert_eq!(result["exhaustive"], false);
            let saved = &result["record"];
            assert_eq!(saved["trace"].as_array().unwrap().len(), steps);
            assert_eq!(saved["states"].as_array().unwrap().len(), steps + 1);
            roundtrip(input, saved);
        }
        for (paths, samples) in [(0, 0), (1, 0), (0, 4), (2, 6)] {
            let limits = Limits {
                paths,
                samples,
                steps: 16,
            };
            let result = explore(input, 9, limits).unwrap();
            assert_eq!(result, explore(input, 9, limits).unwrap());
            assert_eq!(result["paths"], paths + samples);
            assert_eq!(result["samples"], samples);
            assert_eq!(result["exhaustive"], false);
            if paths + samples == 0 {
                assert_eq!(result["interrupted"], "no_path_budget");
                assert!(result["record"].is_null());
            } else {
                assert!(result["interrupted"].is_null());
                roundtrip(input, &result["record"]);
            }
        }
    }

    #[test]
    fn seeded_samples_can_select_different_orders_and_still_replay() {
        let input = (100, 60, 90);
        let limits = Limits {
            paths: 1,
            samples: 3,
            steps: 16,
        };
        let mut choices = Vec::new();
        for seed in 0..8 {
            let result = explore(input, seed, limits).unwrap();
            let saved = &result["record"];
            assert_eq!(result["paths"], 4);
            assert_eq!(saved["seed"], seed);
            assert_eq!(explore(input, seed, limits).unwrap(), result);
            roundtrip(input, saved);
            choices.push(saved["trace"][1]["chosen"].clone());
        }
        assert!(choices.iter().any(|choice| choice != &choices[0]));
    }

    #[test]
    fn replay_rejects_changed_choices_observations_input_and_outcome() {
        let input = (10, 3, 7);
        let original = explore(input, 8, Limits::default()).unwrap()["record"].take();
        assert!(replay((10, 7, 3), &original).is_err());
        for (field, value) in [
            ("/input/1", json!(4)),
            ("/trace/1/runnable/1/at", json!(99)),
            ("/trace/1/chosen/action/2", json!([])),
            ("/trace/5/chosen/serial", json!(999)),
            ("/states/0/balance", json!(9)),
            ("/states/4/A/approved", json!(false)),
            ("/states/16/B/receipt", Value::Null),
            ("/outcome", json!("blocked")),
            ("/seed", Value::Null),
        ] {
            let mut changed = original.clone();
            *changed.pointer_mut(field).unwrap() = value;
            assert!(replay(input, &changed).is_err(), "{field}");
        }
        let mut short = original.clone();
        short["trace"].as_array_mut().unwrap().pop();
        short["states"].as_array_mut().unwrap().pop();
        short["outcome"] = json!("step_limit");
        assert!(replay(input, &short).is_err());
        let mut extra = original.clone();
        extra["trace"]
            .as_array_mut()
            .unwrap()
            .push(original["trace"][0].clone());
        assert!(replay(input, &extra).is_err());
    }
}
