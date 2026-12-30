use super::{render::View, trace};
use std::collections::BTreeMap;
use verificable::testing::fault::{Action, Event, Operation, Outcome};

#[derive(Default)]
pub(super) struct Points {
    names: BTreeMap<String, usize>,
    // Multiple injectors can use the same point and call number. Count
    // observations without assigning any outcome to a particular start.
    balance: BTreeMap<(String, usize), isize>,
}

impl Points {
    fn describe(&mut self, e: &Event) -> Option<String> {
        use Action::*;
        use Operation::*;
        use Outcome::*;
        if e.nth == 0 {
            return None;
        }
        let outcome = match (&e.outcome, e.operation, e.action) {
            (Invalid(_), _, _) => "Invalid",
            (Pending, _, _) => "Pending",
            (Injected, _, Some(Fail)) => "Injected",
            (Returned, Call, None) => "Returned",
            (ResponseLost, Call, Some(LoseResponse)) => "ResponseLost",
            (Written(_), Write { .. }, None) => "Written",
            (Written(n), Write { bytes }, Some(PartialWrite(k)))
                if *n == k && k > 0 && k < bytes =>
            {
                "Written"
            }
            (OperationError, Call, None | Some(LoseResponse))
            | (OperationError, Write { .. }, None | Some(PartialWrite(_))) => "OperationError",
            _ => return None,
        };
        let action = match e.action {
            Some(Fail) => ", planned Fail",
            Some(LoseResponse) => ", planned LoseResponse",
            Some(PartialWrite(_)) => ", planned PartialWrite",
            None => "",
        };
        let id = self.names.len() + 1;
        let point = self.names.entry(e.point.clone()).or_insert(id);
        let op = match e.operation {
            Call => "call",
            Write { .. } => "write",
        };
        Some(format!("point {point}, {op} {}{action}, {outcome}", e.nth))
    }

    // sim_injector emits ordinary sim::observe strings. Only display the
    // categories in its known format. A planned loss is not a lost reply.
    pub fn observed(&mut self, text: &str) -> Option<String> {
        if text.starts_with("fault plan Plan { rules: [") && text.ends_with("] }") {
            return Some("Observed plan (rules hidden)".into());
        }
        let (phase, event) = if let Some(start) = text.strip_prefix("fault start ") {
            ("start", start)
        } else {
            ("event", text.strip_prefix("fault event ")?)
        };
        let [point, nth, operation, action, outcome] = trace::fields(event, "Event { ", " }")?;
        let point = trace::string(point.strip_prefix("point: ")?)?;
        let nth = nth.strip_prefix("nth: ")?.parse().ok()?;
        let operation = match operation.strip_prefix("operation: ")? {
            "Call" => Operation::Call,
            s => Operation::Write {
                bytes: s
                    .strip_prefix("Write { bytes: ")?
                    .strip_suffix(" }")?
                    .parse()
                    .ok()?,
            },
        };
        let action = match action.strip_prefix("action: ")? {
            "None" => None,
            "Some(Fail)" => Some(Action::Fail),
            "Some(LoseResponse)" => Some(Action::LoseResponse),
            s => Some(Action::PartialWrite(
                s.strip_prefix("Some(PartialWrite(")?
                    .strip_suffix("))")?
                    .parse()
                    .ok()?,
            )),
        };
        let outcome = match outcome.strip_prefix("outcome: ")? {
            "Pending" => Outcome::Pending,
            "Returned" => Outcome::Returned,
            "Injected" => Outcome::Injected,
            "ResponseLost" => Outcome::ResponseLost,
            "OperationError" => Outcome::OperationError,
            s if phase == "event" && s.starts_with("Invalid(") && s.ends_with(')') => {
                *self.balance.entry((point, nth)).or_default() -= 1;
                return Some("Observed invalid fault event (details hidden)".into());
            }
            s => Outcome::Written(
                s.strip_prefix("Written(")?
                    .strip_suffix(')')?
                    .parse()
                    .ok()?,
            ),
        };
        if (phase == "start") != (outcome == Outcome::Pending) {
            return None;
        }
        let record = Event {
            point,
            nth,
            operation,
            action,
            outcome,
        };
        let event = self.describe(&record)?;
        *self.balance.entry((record.point, nth)).or_default() +=
            if phase == "start" { 1 } else { -1 };
        Some(format!("Observed {phase}, {event}"))
    }

    pub fn unmatched(&self) -> bool {
        self.balance.values().any(|&n| n != 0)
    }
}

pub(super) fn calls(events: Vec<Event>) -> Result<View, &'static str> {
    if events.is_empty() {
        return Err("empty fault trace");
    }
    let mut view = View::new("Fault injector calls".into());
    view.add(
        None,
        "Scope",
        "Call order only. Test outcome, actors and schedule unavailable.",
    );
    let mut points = Points::default();
    let mut last = BTreeMap::new();
    for (i, e) in events.iter().enumerate() {
        let previous = last.insert(&e.point, e.nth).unwrap_or(0);
        if e.nth <= previous {
            return Err("invalid fault call order");
        }
        if e.nth - previous > 1 {
            view.gap("Earlier calls at this point are missing.");
        }
        let detail = points.describe(e).ok_or("inconsistent fault event")?;
        view.add(Some(i + 1), "Fault", detail);
        if matches!(e.outcome, Outcome::Pending | Outcome::Invalid(_)) {
            view.add(
                None,
                "INCOMPLETE",
                "Unfinished operation or invalid fault plan",
            );
        }
    }
    Ok(view)
}
