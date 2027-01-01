//! Only the synchronous scalar program starts these counters. A site number
//! comes from the original graph, never from a runtime line or a callee name.
use super::{Failure, Input, guard, object};
use std::{
    cell::{Cell, RefCell},
    panic::resume_unwind,
};

thread_local! {
    static VISITS: RefCell<Option<Vec<u64>>> = const { RefCell::new(None) };
    static CHECKING: Cell<bool> = const { Cell::new(false) };
}

/// A panic in a moved predicate cannot be located by its generated line.
pub(super) fn checking() -> bool {
    CHECKING.try_with(Cell::get).unwrap_or_default()
}

pub fn start(sites: usize) {
    VISITS.set(Some(vec![0; sites]));
}

pub fn visit(site: usize) {
    VISITS.with_borrow_mut(|counts| {
        if let Some(counts) = counts {
            counts[site] += 1;
        }
    });
}

/// Stop counting before trying to simplify or confirm a counterexample.
pub(super) fn finish() -> Option<Vec<u64>> {
    VISITS.take()
}

#[derive(Clone, Debug, PartialEq)]
pub struct Rejection {
    pub(super) site: usize,
    arguments: Input,
}

/// This happens after Rust has bound the actual arguments, before the
/// first statement. Propagate a false guard without invoking the panic hook.
pub fn require(site: usize, predicate: impl FnOnce() -> bool, arguments: impl FnOnce() -> Input) {
    CHECKING.set(true);
    let result = guard(predicate);
    CHECKING.set(false);
    let (kind, message) = match result {
        Ok(true) => return,
        Ok(false) => (
            "call_requires_violated",
            "the helper's requires was false".into(),
        ),
        Err(message) => ("call_requires_panicked", message),
    };
    resume_unwind(Box::new(Failure {
        kind,
        message,
        call: Some(Rejection {
            site,
            arguments: arguments(),
        }),
        ..Failure::default()
    }))
}

pub(super) fn event(visits: Option<Vec<u64>>, failure: Option<&Rejection>) -> String {
    let Some(visits) = visits else {
        return String::new();
    };
    let failure = match failure {
        Some(call) => format!(
            r#"{{"site":{},"arguments":{}}}"#,
            call.site,
            object(&call.arguments)
        ),
        None => "null".into(),
    };
    format!(r#","calls":{{"visits":{visits:?},"failure":{failure}}}"#)
}
