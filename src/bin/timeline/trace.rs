//! Protocol 1 stores Rust Debug previews, not structured events. Recognize
//! complete fields only. In particular, commas and apparent decisions in
//! quoted observations or message payloads are never record separators.
mod network;
mod sim;

use super::{fault::Points, render::View};
use std::collections::BTreeMap;

#[derive(Default)]
struct List<'a> {
    items: Vec<&'a str>,
    complete: bool,
}

fn split(body: &str, closed: bool) -> List<'_> {
    let mut list = List::default();
    let mut stack = Vec::new();
    let mut quote = None;
    let mut escape = false;
    let mut start = 0;
    for (i, byte) in body.bytes().enumerate() {
        if let Some(q) = quote {
            if escape {
                escape = false;
            } else if byte == b'\\' {
                escape = true;
            } else if byte == q {
                quote = None;
            }
            continue;
        }
        match byte {
            b'"' | b'\'' => quote = Some(byte),
            b'(' => stack.push(b')'),
            b'[' => stack.push(b']'),
            b'{' => stack.push(b'}'),
            b')' | b']' | b'}' if stack.pop() != Some(byte) => return list,
            b',' if stack.is_empty() => {
                if i <= start || !body[i..].starts_with(", ") {
                    return list;
                }
                list.items.push(&body[start..i]);
                start = i + 2;
            }
            _ => {}
        }
        if stack.len() > 64 {
            return list;
        }
    }
    if closed && stack.is_empty() && quote.is_none() {
        if start < body.len() {
            list.items.push(&body[start..]);
        }
        list.complete = body.is_empty() || start < body.len();
    }
    list
}

fn list(src: Option<&str>, truncated: bool) -> List<'_> {
    let Some(body) = src.and_then(|s| s.strip_prefix('[')) else {
        return List::default();
    };
    if truncated && let Some((prefix, _)) = body.split_once(" … ") {
        // Previews retain both ends. The suffix has no known step index.
        return split(prefix, false);
    }
    match body.strip_suffix(']') {
        Some(full) => split(full, true),
        None => split(body, false),
    }
}

pub(super) fn fields<'a, const N: usize>(
    s: &'a str,
    prefix: &str,
    suffix: &str,
) -> Option<[&'a str; N]> {
    let parts = split(s.strip_prefix(prefix)?.strip_suffix(suffix)?, true);
    if !parts.complete {
        return None;
    }
    parts.items.try_into().ok()
}

pub(super) fn string(s: &str) -> Option<String> {
    if !s.starts_with('"') || !s.ends_with('"') {
        return None;
    }
    // Rust Debug can use escapes that JSON does not recognize.
    Some(syn::parse_str::<syn::LitStr>(s).ok()?.value())
}

fn number(s: &str, prefix: &str) -> Option<u64> {
    s.strip_prefix(prefix)?.parse().ok()
}

fn decision(s: &str, engine: &str) -> Option<String> {
    let [ready, chosen] = fields(s, "Decision { runnable: ", " }")?;
    let chosen = chosen.strip_prefix("chosen: ")?;
    let options = list(Some(ready), false);
    if !options.complete {
        return None;
    }
    let mut matching = options
        .items
        .iter()
        .enumerate()
        .filter(|(_, item)| **item == chosen);
    let (i, _) = matching.next()?;
    if matching.next().is_some() {
        return None;
    }
    let action = match engine {
        "sim" => sim::action(chosen)?,
        "threads" => {
            let [thread, site] = fields(chosen, "Step { ", " }")?;
            format!(
                "thread {}, site {}",
                number(thread, "thread: ")?,
                number(site, "site: ")?
            )
        }
        _ => network::action(chosen).unwrap_or_else(|| "model ID hidden, actor unavailable".into()),
    };
    Some(format!(
        "{action} ({} of {} runnable)",
        i + 1,
        options.items.len()
    ))
}

#[derive(Default)]
struct Observations {
    points: Points,
    aliases: BTreeMap<String, usize>,
}

impl Observations {
    fn alias(&mut self, value: &str) -> usize {
        let id = self.aliases.len() + 1;
        *self.aliases.entry(value.to_owned()).or_insert(id)
    }

    fn state(
        &mut self,
        view: &mut View,
        engine: &str,
        phase: &'static str,
        step: Option<usize>,
        value: &str,
    ) {
        if engine == "sim" {
            if !self.events(view, phase, step, value) {
                view.add(step, "GAP", "Unrecognized simulation snapshot.");
            }
        } else {
            let id = self.alias(value);
            view.add(step, phase, format!("snapshot {id} (value hidden)"));
        }
    }
}

// Thread states include a Debug copy of the original input before the
// snapshots. A business check runs *after* Complete, unlike a worker panic.
enum ThreadEnd {
    Complete,
    Panic,
}

fn snapshots<'a>(
    engine: &str,
    raw: Option<&'a str>,
    clipped: bool,
) -> (List<'a>, Option<ThreadEnd>) {
    if engine != "threads" {
        return (list(raw, clipped), None);
    }
    let Some((_, states)) = raw
        .and_then(|s| s.strip_prefix("Input { initial: "))
        .and_then(|s| s.split_once(" } "))
    else {
        return (List::default(), None);
    };
    let (body, end) = if let Some(body) = states.strip_suffix(" Complete") {
        (body, ThreadEnd::Complete)
    } else if let Some(body) = states.strip_suffix(" Failed(())") {
        (body, ThreadEnd::Panic)
    } else {
        return (List::default(), None);
    };
    let snapshots = list(Some(body), clipped);
    let known = snapshots.complete || clipped && body.starts_with('[') && body.contains(" … ");
    (snapshots, known.then_some(end))
}

pub(super) fn describe(
    view: &mut View,
    engine: &str,
    raw: Option<&str>,
    snapshots_text: Option<&str>,
    reason: Option<&str>,
    clipped: bool,
    (paths, steps): (u64, u64),
) {
    let trace = list(raw, clipped);
    let (states, thread_end) = snapshots(engine, snapshots_text, clipped);
    let offset = if engine == "threads" { 1 } else { 2 };
    let mut choices: Vec<_> = trace
        .items
        .iter()
        .map_while(|s| decision(s, engine))
        .collect();
    if choices.len() as u64 > steps {
        choices.clear();
    }
    let n = choices.len();
    let complete = trace.complete
        && n == trace.items.len()
        && (paths != 1 || n as u64 == steps)
        && states.items.len() <= n + offset;
    view.add(
        None,
        "Path",
        "First recorded failure. Repeated value numbers denote equal previews.",
    );
    if !complete {
        view.gap("Choices missing, truncated or unrecognized. Failure step unavailable.");
    }
    // A short complete array may be missing an interior observation. Do
    // not shift every subsequent event onto the wrong scheduler decision.
    let aligned = !states.complete || !complete || states.items.len() == n + offset;
    if !states.complete || !aligned {
        view.gap("Observations missing, truncated or unaligned.");
    }
    let mut observations = Observations::default();
    let mut values = states.items.into_iter();
    // Models have observations before and after prepare. Thread records
    // have just one setup snapshot. Both then record one state per step.
    for phase in ["Initial", "Prepared"].into_iter().take(offset) {
        if aligned && let Some(s) = values.next() {
            observations.state(view, engine, phase, None, s);
        }
    }
    for (i, choice) in choices.into_iter().enumerate() {
        view.add(Some(i + 1), "Choice", choice);
        if aligned && let Some(s) = values.next() {
            observations.state(view, engine, "Observation", Some(i + 1), s);
        }
    }
    if values.len() > 0 {
        view.gap("Unpaired snapshots follow in recorded order. Step numbers unavailable.");
        for s in values {
            observations.state(view, engine, "Unpaired", None, s);
        }
    }
    if observations.points.unmatched() {
        view.gap("Fault start and outcome counts differ. Some calls have incomplete evidence.");
    }
    let located = complete && (engine != "threads" || thread_end.is_some());
    let location = if !located {
        "Failure location unavailable".to_owned()
    } else if matches!(thread_end, Some(ThreadEnd::Complete)) && n > 0 {
        format!("Property check after step {n}")
    } else if matches!(thread_end, Some(ThreadEnd::Complete)) {
        "Property check after completion".into()
    } else if matches!(thread_end, Some(ThreadEnd::Panic)) {
        "Worker panicked".into()
    } else if n == 0 {
        "During preparation, before the first choice".to_owned()
    } else if engine == "sim" {
        sim::failure(reason).unwrap_or_else(|| format!("At step {n}"))
    } else {
        format!("At step {n}")
    };
    view.add((located && n > 0).then_some(n), "FAILURE", location);
}
