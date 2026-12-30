use super::{Observations, View, fields, list, number, string};

fn task(s: &str) -> Option<u64> {
    number(s.strip_suffix(')')?, "Id(")
}

fn instant(s: &str) -> Option<&str> {
    let value = s.strip_prefix("Instant(")?.strip_suffix(')')?;
    let magnitude = ["ns", "µs", "ms", "s"]
        .iter()
        .find_map(|unit| value.strip_suffix(unit))?;
    let (whole, fraction) = magnitude.split_once('.').unwrap_or((magnitude, "0"));
    whole.parse::<u64>().ok()?;
    fraction.parse::<u64>().ok()?;
    Some(value)
}

pub(super) fn action(s: &str) -> Option<String> {
    if let Some(id) = s.strip_prefix("Poll(") {
        return Some(format!("task {} poll", task(id.strip_suffix(')')?)?));
    }
    if let Some(id) = s.strip_prefix("Cancel(") {
        return Some(format!("task {} cancel", task(id.strip_suffix(')')?)?));
    }
    if s.starts_with("Choose ") {
        let [id, ticket, branch] = fields(s, "Choose { task: ", " }")?;
        let branch = number(branch, "branch: ")?;
        let ticket = number(ticket, "ticket: ")?;
        return Some(format!(
            "task {} first branch {branch}, ticket {ticket}",
            task(id)?
        ));
    }
    let [id, ticket, deadline] = fields(s, "Timer { task: ", " }")?;
    let time = instant(deadline.strip_prefix("deadline: ")?)?;
    let ticket = number(ticket, "ticket: ")?;
    Some(format!(
        "task {} timer {ticket}, virtual deadline {time}",
        task(id)?
    ))
}

pub(super) fn failure(reason: Option<&str>) -> Option<String> {
    let reason = reason?;
    if reason.starts_with("Root(\"") && reason.ends_with("\")") {
        return Some("Root task returned an error (message hidden)".into());
    }
    let [id, _] = fields(reason, "Panic { task: ", " }")?;
    Some(format!("Panic in task {} (message hidden)", task(id)?))
}

fn runtime_event(s: &str) -> Option<String> {
    for kind in [
        "Spawn",
        "Wake",
        "Yield",
        "Abort",
        "Cancelled",
        "Completed",
        "Joined",
    ] {
        if let Some(id) = s.strip_prefix(kind) {
            return Some(format!(
                "{kind} task {}",
                task(id.strip_prefix('(')?.strip_suffix(')')?)?
            ));
        }
    }
    if s.starts_with("RegisteredChoice ") {
        let [ticket, branches] = fields(s, "RegisteredChoice { ticket: ", " }")?;
        return Some(format!(
            "Registered choice {}, {} branches",
            number(ticket, "")?,
            number(branches, "branches: ")?
        ));
    }
    if s.starts_with("RegisteredTimer ") {
        let [ticket, deadline] = fields(s, "RegisteredTimer { ticket: ", " }")?;
        return Some(format!(
            "Registered timer {}, virtual deadline {}",
            number(ticket, "")?,
            instant(deadline.strip_prefix("deadline: ")?)?
        ));
    }
    if let Some(time) = s.strip_prefix("TimerCreated(") {
        return Some(format!(
            "Created timer, virtual deadline {}",
            instant(time.strip_suffix(')')?)?
        ));
    }
    if let Some(ticket) = s.strip_prefix("Removed(") {
        return Some(format!(
            "Removed ticket {}",
            number(ticket.strip_suffix(')')?, "")?
        ));
    }
    match s {
        "Timeout { expired: true }" => Some("Timeout expired".into()),
        "Timeout { expired: false }" => Some("Timeout did not expire".into()),
        _ => None,
    }
}

impl Observations {
    pub(super) fn events(
        &mut self,
        view: &mut View,
        phase: &'static str,
        step: Option<usize>,
        state: &str,
    ) -> bool {
        let Some([_, snapshot]) = fields(state, "(", ")") else {
            return false;
        };
        let Some([now, events]) = fields(snapshot, "State { now: ", " }") else {
            return false;
        };
        let Some(now) = instant(now) else {
            return false;
        };
        let events = list(events.strip_prefix("events: "), false);
        if !events.complete {
            return false;
        }
        view.add(
            step,
            phase,
            format!("Virtual time {now}, {} events", events.items.len()),
        );
        for event in events.items {
            if let Some(value) = event
                .strip_prefix("Observed(")
                .and_then(|s| s.strip_suffix(')'))
                .and_then(string)
            {
                if let Some(detail) = self.points.observed(&value) {
                    view.add(step, "Fault", detail);
                } else {
                    let id = self.alias(&value);
                    view.add(step, "Observed", format!("value {id} (text hidden)"));
                }
            } else if let Some(detail) = runtime_event(event) {
                view.add(step, "Event", detail);
            } else {
                view.add(step, "GAP", "Unrecognized simulation event.");
            }
        }
        true
    }
}
