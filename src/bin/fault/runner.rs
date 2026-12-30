use super::{
    Attempt, Failure, Observation, Report, Site,
    events::{Call, Capture, RUNTIME},
    options::Options,
    select::source_text,
    tool,
};
use crate::mutate::{
    cargo::{self, Suite, Trial},
    sandbox::Sandbox,
};
use std::{collections::BTreeMap, fs, time::Instant};
use verificable::testing::fault::Action;

struct Session<'a> {
    options: &'a Options,
    sandbox: &'a Sandbox,
    deadline: Instant,
}

struct Probe<'a> {
    site: &'a Site,
    body: String,
}

#[derive(PartialEq, Eq)]
struct Run {
    suites: Vec<Suite>,
    calls: Vec<Call>,
}

impl Run {
    fn unambiguous_callers(&self) -> bool {
        // A test may call the operation on an unnamed thread or in a child
        // process. Only a single runnable test can account for such calls.
        if self.calls.is_empty() || self.suites.iter().map(Suite::ran).sum::<usize>() == 1 {
            return true;
        }
        // Keep the map bounded by the capture limit. The same test name
        // can occur in several binaries, but the label has no suite number.
        let mut counts = BTreeMap::new();
        for call in &self.calls {
            let Some(name) = call.test.as_deref() else {
                return false;
            };
            counts.insert(name, 0);
        }
        for (names, ignored) in self.suites.iter().map(Suite::inventory) {
            for name in names {
                let label = name.strip_suffix(" - should panic").unwrap_or(name);
                if let Some(count) = counts.get_mut(label)
                    && ignored.binary_search(name).is_err()
                {
                    *count += 1;
                }
            }
        }
        counts.values().all(|&count| count == 1)
    }

    fn succeeded(&self) -> bool {
        self.suites.iter().all(|s| s.failures().is_empty())
    }

    fn same_tests(&self, other: &Self) -> bool {
        self.suites
            .iter()
            .map(Suite::inventory)
            .eq(other.suites.iter().map(Suite::inventory))
    }

    fn failures(&self) -> Vec<String> {
        self.suites
            .iter()
            .enumerate()
            .flat_map(|(i, s)| {
                s.failures()
                    .iter()
                    .map(move |name| format!("suite {}: {name}", i + 1))
            })
            .take(32)
            .collect()
    }
}

impl Session<'_> {
    fn check(&self) -> Result<std::time::Duration, Failure> {
        self.deadline
            .checked_duration_since(Instant::now())
            .filter(|left| !left.is_zero())
            .ok_or_else(timeout)
    }

    fn once(
        &self,
        probe: Option<&Probe<'_>>,
        plan: Option<(usize, Action)>,
    ) -> Result<Option<Run>, Failure> {
        self.check()?;
        let work = self.sandbox.fresh().map_err(tool)?;
        let mut cmd = self.options.command();
        let capture = if let Some(probe) = probe {
            fs::write(work.root().join(&probe.site.file), &probe.body)
                .map_err(|e| tool(e.to_string()))?;
            let capture = Capture::new(&probe.site.id, plan).map_err(tool)?;
            capture.configure(&mut cmd);
            Some(capture)
        } else {
            None
        };
        let suites = match cargo::run_command(&work, cmd, self.check()?) {
            Trial::Tests(suites) => suites,
            Trial::Unviable if probe.is_some() => return Ok(None),
            Trial::Unviable => return Err(tool("original Cargo project failed to compile")),
            Trial::Error(reason) => return Err(tool(reason)),
            Trial::Timeout => return Err(timeout()),
        };
        let calls = match capture {
            Some(capture) => capture.read().map_err(tool)?,
            None => vec![],
        };
        self.check()?;
        Ok(Some(Run { suites, calls }))
    }

    fn pair(
        &self,
        probe: Option<&Probe<'_>>,
        plan: Option<(usize, Action)>,
    ) -> Result<Result<Run, &'static str>, Failure> {
        let Some(first) = self.once(probe, plan)? else {
            return Ok(Err("unviable"));
        };
        let Some(second) = self.once(probe, plan)? else {
            return Ok(Err("unstable"));
        };
        Ok(if first == second && first.unambiguous_callers() {
            Ok(first)
        } else {
            Err("unstable")
        })
    }
}

fn timeout() -> Failure {
    (124, "fault campaign timed out".into())
}

#[derive(Clone, Copy)]
struct Plan {
    nth: usize,
    action: Action,
}

impl Plan {
    fn label(self) -> &'static str {
        match self.action {
            Action::Fail => "fail",
            Action::LoseResponse => "lose-response",
            Action::PartialWrite(_) => "partial-write",
        }
    }

    fn observed(self, before: &[Call], after: &[Call]) -> bool {
        let Some(i) = self.nth.checked_sub(1) else {
            return false;
        };
        let (Some(a), Some(b)) = (before.get(i), after.get(i)) else {
            return false;
        };
        let outcome = match self.action {
            Action::Fail => "injected",
            Action::LoseResponse => "response_lost",
            Action::PartialWrite(bytes) if a.len.is_some_and(|len| bytes > 0 && bytes < len) => {
                "partial_write"
            }
            Action::PartialWrite(_) => return false,
        };
        before[..i] == after[..i]
            && a.outcome == "returned"
            && a.nth == self.nth
            && (a.nth, a.len, &a.test) == (b.nth, b.len, &b.test)
            && b.outcome == outcome
            && after[i + 1..]
                .iter()
                .all(|call| matches!(call.outcome.as_str(), "returned" | "operation_error"))
    }
}

fn plans(calls: &[Call], write: bool, options: &Options) -> Vec<Plan> {
    let mut result = vec![];
    for call in calls {
        if call.outcome != "returned" || options.nth.is_some_and(|n| n != call.nth) {
            continue;
        }
        let partial = call
            .len
            .filter(|n| write && *n > 1)
            .map(|n| Action::PartialWrite(n / 2));
        for action in [Some(Action::Fail), Some(Action::LoseResponse), partial]
            .into_iter()
            .flatten()
        {
            let plan = Plan {
                nth: call.nth,
                action,
            };
            if options
                .action
                .as_deref()
                .is_none_or(|name| name == plan.label())
            {
                result.push(plan);
            }
        }
    }
    result
}

fn attempt(
    session: &Session<'_>,
    probe: &Probe<'_>,
    baseline: &Run,
    plan: Plan,
    report: &mut Report,
) -> Result<(), Failure> {
    let mut entry = Attempt {
        id: probe.site.id.clone(),
        nth: plan.nth,
        action: plan.label(),
        prefix_bytes: match plan.action {
            Action::PartialWrite(n) => Some(n),
            _ => None,
        },
        status: "incomplete",
        failed_tests: vec![],
    };
    report.summary.attempted += 1;
    let result = session.pair(Some(probe), Some((plan.nth, plan.action)));
    entry.status = match &result {
        Err(_) => "interrupted",
        Ok(Err(status)) => status,
        Ok(Ok(run)) if !baseline.same_tests(run) => "inventory_changed",
        Ok(Ok(run)) if !plan.observed(&baseline.calls, &run.calls) => "unconfirmed",
        Ok(Ok(run)) if !run.succeeded() => {
            report.summary.failed += 1;
            entry.failed_tests = run.failures();
            "failed"
        }
        Ok(Ok(_)) => {
            report.summary.passed += 1;
            "passed"
        }
    };
    if matches!(entry.status, "failed" | "passed") {
        report.summary.injected += 1;
    } else {
        report.summary.incomplete += 1;
    }
    report.attempts.push(entry);
    result.map(|_| ())
}

fn observe(
    session: &Session<'_>,
    original: &Run,
    probe: &Probe<'_>,
    report: &mut Report,
) -> Result<Option<Run>, Failure> {
    let mut entry = Observation {
        id: probe.site.id.clone(),
        status: "observed",
        calls: 0,
        successful: 0,
    };
    let result = session.pair(Some(probe), None)?;
    match &result {
        Err(status) => entry.status = status,
        Ok(run) if run.suites != original.suites => entry.status = "baseline_changed",
        Ok(run) if run.calls.is_empty() => {
            report.summary.not_reached += 1;
            entry.status = "not_reached";
        }
        Ok(run) => {
            if !run.calls.iter().enumerate().all(|(i, call)| {
                call.nth == i + 1 && matches!(call.outcome.as_str(), "returned" | "operation_error")
            }) {
                return Err(tool("inconsistent calls in fault observation"));
            }
            entry.calls = run.calls.len();
            entry.successful = run.calls.iter().filter(|c| c.outcome == "returned").count();
            if entry.successful == 0 {
                entry.status = "operation_error";
            }
        }
    }
    let observed = entry.status == "observed";
    report.observations.push(entry);
    if !observed {
        report.summary.incomplete += 1;
        return Ok(None);
    }
    Ok(result.ok())
}

pub(super) fn campaign(
    options: &Options,
    sandbox: &Sandbox,
    deadline: Instant,
    sites: &[Site],
    report: &mut Report,
) -> Result<(), Failure> {
    let session = Session {
        options,
        sandbox,
        deadline,
    };
    let Ok(original) = session.pair(None, None)? else {
        report.incomplete("original Cargo results were unstable");
        return Ok(());
    };
    report.original_tests = original.suites.iter().map(Suite::ran).sum();
    if !original.succeeded() || report.original_tests == 0 {
        report.incomplete("original Cargo tests failed or none ran");
        return Ok(());
    }
    for site in sites {
        if report.summary.attempted == options.limit {
            report.incomplete("fault limit reached before all selected sites were observed");
            break;
        }
        let source = source_text(sandbox.pristine(), &site.file)?;
        let body = site.instrument(&source, RUNTIME).map_err(tool)?;
        let probe = Probe { site, body };
        let Some(baseline) = observe(&session, &original, &probe, report)? else {
            continue;
        };
        let plans = plans(&baseline.calls, site.write, options);
        if plans.is_empty() {
            report.incomplete(format!("no matching successful call at {}", site.id));
        }
        for plan in plans {
            if report.summary.attempted == options.limit {
                report.incomplete("fault limit reached. Narrow --id, --nth or --action");
                return Ok(());
            }
            attempt(&session, &probe, &baseline, plan, report)?;
        }
    }
    session.check()?;
    Ok(())
}
