//! Explicit PBT of the caller with dynamic checks of its helpers' preconditions.
mod plan;

use super::{Edition, Kind, Status, TestReport, Tester, analyze, program};
use crate::{
    Error,
    incremental::{Entry, Method},
};
pub(super) use plan::Plan;
use serde::Deserialize;
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    fmt::Write,
    fs,
    ops::{Deref, Range},
    time::Instant,
};

// A constant arithmetic fault in a contract can be behind a short circuit.
// Let Rust evaluate only the generated predicate, with overflow checks on.
// Keep the compiler's usual diagnostics for all user function bodies.
pub(super) const GUARD_LINTS: &str = "#[allow(unconditional_panic, arithmetic_overflow)] ";

/// One syntactic call in the selected function or one of its helpers.
/// Ranges are half-open UTF-8 byte offsets in the untouched source.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CallObservation {
    /// Function containing the call expression.
    pub caller: String,
    /// Directly called free function.
    pub callee: String,
    /// The entire call expression.
    pub range: Range<usize>,
    /// Original precondition attribute, if any.
    pub requires: Option<Range<usize>>,
    /// Calls whose arguments finished evaluating, including a failed guard.
    /// Excludes simplification attempts and confirmation runs.
    pub visits: u64,
}

impl CallObservation {
    fn json(&self) -> Value {
        json!({
            "caller": self.caller, "callee": self.callee,
            "start": self.range.start, "end": self.range.end, "requires": self.requires,
        })
    }
}

/// Where a helper's precondition failed, separately from the root input.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct CallFailure {
    /// Zero-based index in [`CallTestReport::calls`].
    pub site: usize,
    /// Helper parameter names and actual values.
    pub arguments: BTreeMap<String, String>,
}

/// The terminal event uses indices from the same immutable plan in both
/// processes. Only the first process can report the full visit counts.
#[derive(Deserialize)]
pub(super) struct Events {
    visits: Vec<u64>,
    failure: Option<CallFailure>,
}

impl Events {
    pub(super) fn read(event: &Value) -> Result<Option<Self>, Error> {
        let Some(calls) = event.get("calls") else {
            return Ok(None);
        };
        let invalid = || Error::Evidence("invalid call observations".into());
        let events = Self::deserialize(calls).map_err(|_| invalid())?;
        if let Some(call) = &events.failure
            && (events.visits.get(call.site).is_none_or(|&n| n == 0) || call.arguments.is_empty())
        {
            return Err(invalid());
        }
        Ok(Some(events))
    }

    pub(super) fn reproduced(&self, event: &Value) -> bool {
        matches!(Self::read(event), Ok(Some(next))
            if self.visits.len() == next.visits.len() && self.failure == next.failure)
    }
}

#[test]
fn replay_needs_the_same_site_and_arguments_but_counts_only_one_input() {
    let event = |site, x, visits| {
        json!({"calls": {
            "visits": visits, "failure": {"site":site, "arguments":{"x":x}}
        }})
    };
    let first = Events::read(&event(0, "20", [9, 12])).unwrap().unwrap();
    assert!(first.reproduced(&event(0, "20", [1, 0])));
    assert!(!first.reproduced(&event(1, "20", [0, 1])));
    assert!(!first.reproduced(&event(0, "19", [1, 0])));
    assert!(!first.reproduced(&event(0, "20", [0, 0])));
    assert!(!first.reproduced(&json!({})));
}

/// Result of [`Tester::sample_with_calls`]. Only the root is a test target.
#[derive(Debug)]
pub struct CallTestReport {
    /// Root test, including the original input, failure kind and replay token.
    pub report: TestReport,
    /// Sites in source function order and argument-before-caller order within
    /// each function. Empty when no calls exist or no evidence was collected.
    pub calls: Vec<CallObservation>,
    /// Present only for a reached helper's false or panicking precondition.
    pub call_failure: Option<CallFailure>,
}

impl Deref for CallTestReport {
    type Target = TestReport;

    fn deref(&self) -> &TestReport {
        &self.report
    }
}

impl CallTestReport {
    /// The ordinary test report plus per-site counts and the failing call.
    pub fn json(&self) -> Value {
        let mut value = self.report.json();
        value["check_calls"] = json!(true);
        let Some(target) = value["targets"].get_mut(0) else {
            return value;
        };
        target["calls"] = self
            .calls
            .iter()
            .map(|site| {
                let mut call = site.json();
                call["visits"] = json!(site.visits);
                call
            })
            .collect();
        if let Some(failure) = &self.call_failure
            && let Some(site) = self.calls.get(failure.site)
        {
            let mut call = site.json();
            call["arguments"] = json!(failure.arguments);
            target["failure"]["call"] = call;
        }
        value
    }

    /// Include the same instrumentation in any suggested replay command.
    pub fn text(&self, file: &str) -> String {
        self.report
            .render(file, self.edition != Edition::default(), Some(self))
    }

    pub(super) fn write_details(&self, out: &mut String) {
        for (index, call) in self.calls.iter().enumerate() {
            let _ = write!(
                out,
                "  call {} -> {} [{},{}) visits={}",
                call.caller, call.callee, call.range.start, call.range.end, call.visits
            );
            if let Some(range) = &call.requires {
                let _ = write!(out, " requires=[{},{})", range.start, range.end);
            }
            if let Some(failure) = &self.call_failure
                && failure.site == index
            {
                out.push_str(" failed with");
                for (name, value) in &failure.arguments {
                    let _ = write!(out, " {name}={value}");
                }
            }
            out.push('\n');
        }
    }

    fn record(&mut self, mut plan: Plan, events: Option<Events>) -> Result<(), Error> {
        let failure = self.targets[0].failure.as_ref().map(|f| f.kind);
        if events.is_none() && matches!(failure, Some(Kind::TimedOut | Kind::Crashed)) {
            self.report.targets[0]
                .notes
                .push("call counts unavailable because execution stopped".into());
            return Ok(());
        }
        let inconsistent = || Error::Evidence("inconsistent call observations".into());
        let Events {
            visits,
            failure: call,
        } = events.ok_or_else(inconsistent)?;
        if visits.len() != plan.len()
            || call.is_some()
                != matches!(
                    failure,
                    Some(Kind::CallRequiresViolated | Kind::CallRequiresPanicked)
                )
        {
            return Err(inconsistent());
        }
        for (site, visits) in plan.sites.iter_mut().zip(visits) {
            site.visits = visits;
        }
        if let Some(call) = &call
            && plan.sites[call.site].requires.is_none()
        {
            return Err(inconsistent());
        }
        self.calls = plan.sites;
        self.call_failure = call;
        Ok(())
    }
}

impl Tester {
    /// Sample one standalone scalar free function. Check each helper's
    /// `requires` after evaluating its arguments and before running its body.
    /// Entry `requires` still filters. Only the root's `ensures` runs.
    ///
    /// Uses the acyclic same-file calls resolved by [`crate::scan_with_calls`].
    /// Inputs and results are by-value `bool`, `u8`, `u16`, `u32` or `u64`.
    /// Unresolved calls and unknown preconditions are unsupported.
    ///
    /// This always executes fresh. A replay token selects the same generator
    /// choices as [`Tester::sample`]. It does not pin the source or site.
    /// This executes trusted Rust and never verifies a proof obligation.
    pub fn sample_with_calls(&self, source: &str, function: &str) -> Result<CallTestReport, Error> {
        let start = Instant::now();
        if self.prove {
            return Err(Error::Input("choose either sampling or proof".into()));
        }
        if function.contains("::") || function.contains('<') {
            return Err(Error::Input(
                "checking calls needs the unqualified name of a scalar free function".into(),
            ));
        }
        self.validate(Some(function))?;
        let file = analyze::for_calls(source, function)?;
        let (report, selected) = self.prepare(&file, Some(function), true)?;
        let [root] = selected.as_slice() else {
            return Err(Error::Input(format!("ambiguous function {function}")));
        };
        let mut result = CallTestReport {
            report,
            calls: Vec::new(),
            call_failure: None,
        };
        if self.coverage {
            result
                .report
                .exclude_coverage("--check-calls inserts guards that change source positions");
        }
        let target = &mut result.report.targets[0];
        let plan = match Plan::new(source, &file, root) {
            Ok(plan) if target.status == Status::Incomplete => plan,
            Ok(_) => return Ok(result),
            Err(reason) => {
                target.status = Status::Unsupported;
                target.reason = Some(format!("cannot check calls for {function}: {reason}"));
                target.methods.clear();
                return Ok(result);
            }
        };
        target.notes.push(
            "Only reached helper preconditions are checked. Helper postconditions need separate checks."
                .into(),
        );
        // Ordinary PBT records contain no site counts or helper checks.
        let _entry = Entry::new(Method::Pbt, function, None);
        let run = self.verifier.workspace(start, |runner| {
            fs::create_dir(runner.dir.join("run"))?;
            let program = program::generate_with_calls(
                source,
                &file,
                &selected,
                program::Flavor::Direct,
                self.edition,
                Some(&plan),
            )?;
            let native = self.direct(runner, &program)?;
            self.check(target, 0, &native, &native)
        });
        if let Err(error) = run.and_then(|events| result.record(plan, events)) {
            result.report.error = Some(error);
        }
        Ok(result)
    }
}
