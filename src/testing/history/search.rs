use super::{Conflict, Event, History, Mismatch, RecordError, Verdict};
use std::{
    collections::{BTreeMap, BTreeSet},
    panic::{AssertUnwindSafe, catch_unwind},
};

pub(super) struct Call<'a, I, R> {
    id: u64,
    start: usize,
    end: usize,
    input: &'a I,
    response: Option<&'a R>,
}

// Keep completed IDs in the map so a retry cannot overwrite a response.
// Calls enter the output in increasing response time.
pub(super) fn validate<I, R, S>(
    history: &History<I, R>,
) -> Result<Vec<Call<'_, I, R>>, Verdict<S, R>> {
    if history.events.is_empty() && history.unknowns.is_empty() {
        return Err(Verdict::Empty);
    }
    let mut ids = BTreeMap::new();
    let mut calls = Vec::new();
    for (time, event) in history.timeline().enumerate() {
        let invalid = |id, error| Verdict::Invalid {
            event: time,
            id,
            error,
        };
        match event {
            Event::Invoke { id, input } => {
                if ids.insert(id, Some((time, input))).is_some() {
                    return Err(invalid(id, RecordError::DuplicateInvocation));
                }
            }
            Event::Respond { id, response } => {
                let entry = ids
                    .get_mut(&id)
                    .ok_or_else(|| invalid(id, RecordError::UnknownCall))?;
                let (start, input) = entry
                    .take()
                    .ok_or_else(|| invalid(id, RecordError::DuplicateResponse))?;
                calls.push(Call {
                    id,
                    start,
                    end: time,
                    input,
                    response,
                });
            }
        }
    }
    if calls.len() != ids.len() {
        let pending = ids
            .into_iter()
            .filter_map(|(id, entry)| entry.map(|_| id))
            .collect();
        return Err(Verdict::Pending(pending));
    }
    Ok(calls)
}

pub(super) fn check<S: Clone + Eq, I, R: Clone + Eq>(
    calls: &[Call<'_, I, R>],
    initial: S,
    observed: S,
    budget: usize,
    model: impl Fn(&mut S, &I) -> Result<R, String>,
    attempts: &mut usize,
) -> Verdict<S, R> {
    // Index the remaining calls by both boundaries. A call has no remaining
    // predecessor exactly when it started before the earliest remaining end.
    let mut starts: BTreeMap<_, _> = calls
        .iter()
        .enumerate()
        .map(|(i, c)| (c.start, i))
        .collect();
    let mut ends: BTreeSet<_> = (0..calls.len()).collect();

    // Store the previous state for each chosen call on the heap. Even a
    // long serial history needs no recursion or table of pairwise edges.
    let mut stack = Vec::new();
    let order = |stack: &[(usize, Option<S>)]| {
        stack
            .iter()
            .filter_map(|(i, previous)| previous.as_ref().map(|_| calls[*i].id))
            .collect()
    };
    let mut state = initial;
    let mut cursor = 0;
    let mut first = None;
    let mut mismatches = Vec::new();
    loop {
        let candidate = ends
            .first()
            .and_then(|&earliest| starts.range(cursor..calls[earliest].end).next());
        if let Some((&start, &i)) = candidate {
            if *attempts == budget {
                return Verdict::Exhausted;
            }
            *attempts += 1;
            let call = &calls[i];
            let mut next = state.clone();
            let result = catch_unwind(AssertUnwindSafe(|| model(&mut next, call.input)));
            let expected = match result.unwrap_or_else(|_| Err("model panicked".into())) {
                Ok(response) => response,
                Err(reason) => {
                    return Verdict::ModelError {
                        prefix: order(&stack),
                        id: call.id,
                        reason,
                    };
                }
            };
            if let Some(response) = call.response
                && expected != *response
            {
                if first.is_none() {
                    mismatches.push(Mismatch {
                        id: call.id,
                        expected,
                        observed: response.clone(),
                    });
                }
                cursor = start + 1;
            } else {
                // This prefix has a compatible extension. Only a deeper
                // prefix can be the first dead end.
                mismatches.clear();
                stack.push((i, Some(state)));
                state = next;
                starts.remove(&start);
                ends.remove(&i);
                cursor = 0;
            }
            continue;
        }

        if ends.is_empty() {
            if state == observed {
                return Verdict::Witness(order(&stack));
            }
            if !matches!(first, Some(Conflict::FinalState { .. })) {
                first = Some(Conflict::FinalState {
                    order: order(&stack),
                    expected: state.clone(),
                    observed: observed.clone(),
                });
            }
        } else if first.is_none() {
            first = Some(Conflict::Responses {
                prefix: order(&stack),
                mismatches: std::mem::take(&mut mismatches),
            });
        }

        // Try the next eligible sibling. Reaching the exact budget after
        // the last candidate still permits an exhaustive verdict.
        let Some((i, previous)) = stack.pop() else {
            return Verdict::Violation(first.expect("each exhausted path has a conflict"));
        };
        if let Some(before) = previous {
            state = before;
            if calls[i].response.is_none() {
                // Keep the call out of the remaining sets while trying
                // the same suffix without it. A skipped call needs no undo.
                stack.push((i, None));
                cursor = 0;
                continue;
            }
        }
        cursor = calls[i].start + 1;
        starts.insert(calls[i].start, i);
        ends.insert(i);
    }
}
