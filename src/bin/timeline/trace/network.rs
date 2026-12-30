//! Only the standard network::Choice Debug shape exposes endpoints.
//! Payloads, message IDs and timer tokens never enter the view.
use super::{fields, number};

pub(super) fn action(s: &str) -> Option<String> {
    let [at, serial, action] = fields(s, "Choice { at: ", " }")?;
    let tick = number(at, "")?;
    number(serial, "serial: ")?;
    let action = action.strip_prefix("action: ")?;
    let event = if action == "Dispatch(Start)" {
        "start".to_owned()
    } else if action.starts_with("Send(") {
        let [packet, effect] = fields(action, "Send(", ")")?;
        let fault = match effect {
            "Drop" => "Drop".to_owned(),
            s if s.starts_with("Deliver(") => {
                format!(
                    "Deliver after {} ticks",
                    number(s.strip_suffix(')')?, "Deliver(")?
                )
            }
            s => {
                let [a, b] = fields(s, "Duplicate(", ")")?;
                format!(
                    "Duplicate after {} and {} ticks",
                    number(a, "")?,
                    number(b, "")?
                )
            }
        };
        format!("send {}, {fault}", message(packet)?)
    } else if action.starts_with("Dispatch(Message(") {
        let [packet] = fields(action, "Dispatch(Message(", "))")?;
        format!("receive {}", message(packet)?)
    } else if action.starts_with("Dispatch(Timer ") {
        let [node, _] = fields(action, "Dispatch(Timer { node: ", " })")?;
        format!("node {} timer", number(node, "")?)
    } else if action.starts_with("Disconnected ") {
        let [packet, flight] = fields(action, "Disconnected { message: ", " }")?;
        let when = if flight.strip_prefix("in_flight: ")?.parse::<bool>().ok()? {
            "in flight"
        } else {
            "at send"
        };
        format!("disconnected {when}, {}", message(packet)?)
    } else {
        let [from, to, up] = fields(action, "Link { from: ", " }")?;
        let state = if up.strip_prefix("up: ")?.parse::<bool>().ok()? {
            "up"
        } else {
            "down"
        };
        format!(
            "link {} to {} {state}",
            number(from, "")?,
            number(to, "to: ")?
        )
    };
    Some(format!("virtual tick {tick}, {event}"))
}

fn message(s: &str) -> Option<String> {
    let [direction, from, to, id, attempt, payload] = fields(s, "Message { direction: ", " }")?;
    if !matches!(direction, "Request" | "Response") {
        return None;
    }
    number(id, "id: ")?;
    payload.strip_prefix("payload: ")?;
    let from = number(from, "from: ")?;
    let to = number(to, "to: ")?;
    let attempt = number(attempt, "attempt: ")?;
    Some(format!(
        "{direction} from node {from} to node {to}, attempt {attempt}"
    ))
}
