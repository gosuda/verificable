use super::{
    Attempt, Failure, Observation, Report, Site,
    events::{Call, Capture, RUNTIME},
    incremental::{self, Campaign, Original},
    options::Options,
    select::source_text,
    tool,
};
use crate::mutate::{
    cargo::{self, Suite, Trial},
    sandbox::Sandbox,
};
use std::{collections::BTreeMap, fs, time::Instant};
use verificable::{incremental::Key, testing::fault::Action};

struct Session<'a> {
    options: &'a Options,
    sandbox: &'a Sandbox,
    deadline: Instant,
    cache: &'a mut Campaign,
}

struct Probe<'a> {
    site: &'a Site,
    body: String,
    key: Option<Key>,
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
        report: &mut Report,
    ) -> Result<Option<Run>, Failure> {
        self.check()?;
        let work = self.sandbox.fresh().map_err(tool)?;
        let mut cmd = self.options.command();
        let capture = if let Some(probe) = probe {
            fs::write(work.root().join(&probe.site.file), &probe.body)
                .map_err(|e| tool(e.to_string()))?;
            let capture = Capture::new_in(work.scratch(), &probe.site.id, plan).map_err(tool)?;
            capture.configure(&mut cmd);
            Some(capture)
        } else {
            None
        };
        let suites = match cargo::run_command(&work, cmd, self.check()?) {
            Trial::Tests(suites) => suites,
            Trial::Unviable if probe.is_some() => return Ok(None),
            Trial::Unviable => return Err(tool("original Cargo project failed to compile")),
            Trial::BuildFailed(failure) => {
                let reason = failure.message();
                report.build = Some(failure);
                return Err(tool(reason));
            }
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
        report: &mut Report,
    ) -> Result<Result<Run, &'static str>, Failure> {
        let Some(mut first) = self.once(probe, plan, report)? else {
            return Ok(Err("unviable"));
        };
        let Some(second) = self.once(probe, plan, report)? else {
            return Ok(Err("unstable"));
        };
        Ok(if first == second && first.unambiguous_callers() {
            if self.cache.key.is_some() {
                incremental::redact(&mut first.calls);
            }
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

    fn expected(self, before: &[Call]) -> Option<Call> {
        let mut call = before.get(self.nth.checked_sub(1)?)?.clone();
        if call.nth != self.nth || call.outcome != "returned" {
            return None;
        }
        call.outcome = match self.action {
            Action::Fail => "injected",
            Action::LoseResponse => "response_lost",
            Action::PartialWrite(bytes) if call.len.is_some_and(|len| bytes > 0 && bytes < len) => {
                "partial_write"
            }
            Action::PartialWrite(_) => return None,
        }
        .into();
        Some(call)
    }

    fn observed(self, before: &[Call], after: &[Call]) -> bool {
        let Some(event) = self.expected(before) else {
            return false;
        };
        let i = self.nth - 1;
        after.get(i) == Some(&event)
            && before[..i] == after[..i]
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
    session: &mut Session<'_>,
    probe: &Probe<'_>,
    original: &Original,
    baseline: &[Call],
    plan: Plan,
    report: &mut Report,
) -> Result<(), Failure> {
    session.check()?;
    let mut entry = Attempt {
        id: probe.site.id.clone(),
        nth: plan.nth,
        action: plan.label(),
        prefix_bytes: match plan.action {
            Action::PartialWrite(n) => Some(n),
            _ => None,
        },
        status: "passed",
        failed_tests: vec![],
    };
    report.summary.attempted += 1;
    let mut key = probe.key.clone();
    if let Some(key) = &mut key {
        key.add("inject").add(serde_json::to_vec(&entry).unwrap());
    }
    let name = format!("{} {} {}", entry.id, entry.nth, entry.action);
    let i = plan.nth - 1;
    let (saved, hit) = incremental::lookup(&name, key, |value| {
        let expected = plan.expected(baseline)?;
        (*value == incremental::injection(&entry, &baseline[..i], &expected)).then_some(())
    });
    let mut result = Ok(());
    if hit.is_none() {
        let trials = session.pair(Some(probe), Some((plan.nth, plan.action)), report);
        entry.status = match &trials {
            Err(_) => "interrupted",
            Ok(Err(status)) => status,
            Ok(Ok(run)) if !original.matches(&run.suites) => "inventory_changed",
            Ok(Ok(run)) if !plan.observed(baseline, &run.calls) => "unconfirmed",
            Ok(Ok(run)) if !run.succeeded() => {
                entry.failed_tests = run.failures();
                "failed"
            }
            Ok(Ok(run)) => {
                session.cache.stage(saved, || {
                    incremental::injection(&entry, &run.calls[..i], &run.calls[i])
                });
                "passed"
            }
        };
        result = trials.map(|_| ());
    }
    match entry.status {
        "failed" => report.summary.failed += 1,
        "passed" => report.summary.passed += 1,
        _ => report.summary.incomplete += 1,
    }
    if matches!(entry.status, "failed" | "passed") {
        report.summary.injected += 1;
    }
    report.attempts.push(entry);
    result
}

impl Observation {
    pub(super) fn observed(id: &str, calls: &[Call]) -> Self {
        Self {
            id: id.to_owned(),
            status: "observed",
            calls: calls.len(),
            successful: calls.iter().filter(|c| c.outcome == "returned").count(),
        }
    }
}

fn observe(
    session: &mut Session<'_>,
    original: &Original,
    probe: &Probe<'_>,
    report: &mut Report,
) -> Result<Option<Vec<Call>>, Failure> {
    session.check()?;
    let site = probe.site;
    let (saved, hit) = incremental::lookup(
        &format!("{} observe", site.id),
        probe.key.clone(),
        |value| incremental::restore_observation(value, site, original.tests),
    );
    if let Some(calls) = hit {
        report
            .observations
            .push(Observation::observed(&site.id, &calls));
        return Ok(Some(calls));
    }
    let mut entry = Observation::observed(&site.id, &[]);
    let result = session.pair(Some(probe), None, report)?;
    match &result {
        Err(status) => entry.status = status,
        Ok(run) if !run.succeeded() || !original.matches(&run.suites) => {
            entry.status = "baseline_changed"
        }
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
            entry = Observation::observed(&site.id, &run.calls);
            if entry.successful == 0 {
                entry.status = "operation_error";
            } else {
                session
                    .cache
                    .stage(saved, || incremental::observation(&entry, &run.calls));
            }
        }
    }
    let observed = entry.status == "observed";
    report.observations.push(entry);
    if !observed {
        report.summary.incomplete += 1;
        return Ok(None);
    }
    Ok(result.ok().map(|run| run.calls))
}

fn original(session: &mut Session<'_>, report: &mut Report) -> Result<Option<Original>, Failure> {
    let (saved, hit) =
        incremental::lookup("original", session.cache.key.clone(), Original::restore);
    if let Some(original) = hit {
        report.original_tests = original.tests;
        return Ok(Some(original));
    }
    let Ok(original) = session.pair(None, None, report)? else {
        report.incomplete("original Cargo results were unstable");
        return Ok(None);
    };
    report.original_tests = original.suites.iter().map(Suite::ran).sum();
    if !original.succeeded() || report.original_tests == 0 {
        report.incomplete("original Cargo tests failed or none ran");
        return Ok(None);
    }
    let tests = Original::new(report.original_tests, original.suites);
    session.cache.stage(saved, || tests.value());
    Ok(Some(tests))
}

pub(super) fn campaign(
    options: &Options,
    sandbox: &Sandbox,
    deadline: Instant,
    sites: &[Site],
    report: &mut Report,
    cache: &mut Campaign,
) -> Result<(), Failure> {
    let mut session = Session {
        options,
        sandbox,
        deadline,
        cache,
    };
    // A cached original must also refer to the selected toolchain's Cargo.
    if session.cache.key.is_some() {
        sandbox.prepare_cargo(session.check()?).map_err(|error| {
            if error.kind() == std::io::ErrorKind::TimedOut {
                timeout()
            } else {
                tool(error.to_string())
            }
        })?;
    }
    session.check()?;
    let Some(original) = original(&mut session, report)? else {
        return Ok(());
    };
    if let Some(key) = &mut session.cache.key {
        key.add(serde_json::to_vec(&original).unwrap());
    }
    for site in sites {
        if report.summary.attempted == options.limit {
            report.incomplete("fault limit reached before all selected sites were observed");
            break;
        }
        let source = source_text(sandbox.pristine(), &site.file)?;
        let body = site.instrument(&source, RUNTIME).map_err(tool)?;
        let mut key = session.cache.key.clone();
        if let Some(key) = &mut key {
            key.add("observe").add(&site.id).add(&body);
        }
        let mut probe = Probe { site, body, key };
        let Some(baseline) = observe(&mut session, &original, &probe, report)? else {
            continue;
        };
        if let Some(key) = &mut probe.key {
            key.add(serde_json::to_vec(&baseline).unwrap());
        }
        let plans = plans(&baseline, site.write, options);
        if plans.is_empty() {
            report.incomplete(format!("no matching successful call at {}", site.id));
        }
        for plan in plans {
            if report.summary.attempted == options.limit {
                report.incomplete("fault limit reached. Narrow --id, --nth or --action");
                return Ok(());
            }
            attempt(&mut session, &probe, &original, &baseline, plan, report)?;
        }
    }
    session.check().map(|_| ())
}
