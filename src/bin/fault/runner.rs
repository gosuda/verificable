mod binaries;

use super::{
    Attempt, Failure, Observation, Report, Site, Target,
    events::{Call, Capture, RUNTIME},
    incremental::{self, Campaign, Original},
    options::Options,
    report::MAX_BYTES,
    resume,
    select::source_text,
    tool,
};
use crate::mutate::{
    cargo::{self, Suite, Trial},
    sandbox::Sandbox,
};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, time::Instant};
use verificable::{incremental::Key, testing::fault::Action};

struct Session<'a> {
    options: &'a Options,
    sandbox: &'a Sandbox,
    deadline: Instant,
    cache: &'a mut Campaign,
    row_bytes_left: usize,
}

struct Probe<'a> {
    site: &'a Site,
    body: String,
    key: Option<Key>,
}

#[derive(PartialEq, Eq)]
struct Run {
    suites: Vec<Suite>,
    binaries: Option<Vec<String>>,
    calls: Vec<Call>,
}

impl Run {
    fn unambiguous_callers(&self) -> bool {
        // A test may call the operation on an unnamed thread or in a child
        // process. Only a single runnable test can account for such calls.
        if self.calls.is_empty() || self.suites.iter().map(Suite::ran).sum::<usize>() == 1 {
            return true;
        }
        // Keep the map bounded by the capture limit. Without an exact
        // executable-to-suite mapping a label must still be unique globally.
        let mut counts = BTreeMap::new();
        for call in &self.calls {
            let Some(name) = call.test.as_deref() else {
                return false;
            };
            let binary = self.binaries.as_ref().and(call.binary.as_deref());
            counts.insert((binary, name), 0);
        }
        for (i, (names, ignored)) in self.suites.iter().map(Suite::inventory).enumerate() {
            let binary = self.binaries.as_ref().map(|names| names[i].as_str());
            for name in names {
                let label = name.strip_suffix(" - should panic").unwrap_or(name);
                if ignored.binary_search(name).is_ok() {
                    continue;
                }
                if let Some(count) = counts.get_mut(&(binary, label)) {
                    *count += 1;
                }
                // An executable name can fall outside the journal alphabet.
                // A globally unique label still has its original meaning.
                if binary.is_some()
                    && let Some(count) = counts.get_mut(&(None, label))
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

    fn failures(&self, row_bytes_left: &mut usize) -> Result<Vec<String>, Failure> {
        self.suites
            .iter()
            .enumerate()
            .flat_map(|(i, s)| s.failures().iter().map(move |name| (i, name)))
            .take(32)
            .map(|(i, name)| {
                reserve_row_bytes(row_bytes_left, name.len())?;
                Ok(format!("suite {}: {name}", i + 1))
            })
            .collect()
    }
}

// A site bounds its own journal, but a campaign accumulates rows across
// sites. Account for a lower bound (IDs and failure names) before retaining
// them. Report::json still checks the exact serialized size.
fn reserve_row_bytes(left: &mut usize, bytes: usize) -> Result<(), Failure> {
    *left = left
        .checked_sub(bytes)
        .ok_or_else(|| tool("fault report exceeds 16 MiB. Narrow the scope"))?;
    Ok(())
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
        // Keep Cargo's existing build and libtest checks authoritative. The
        // optional binary mapping only disambiguates the inventory it accepts.
        cmd.env_remove("RUST_TEST_NOCAPTURE");
        let mut binaries = None;
        let trial = match work.run(cmd, self.check()?) {
            Ok(output) => {
                if !output.timed_out && !output.truncated {
                    binaries = binaries::order(&output.stdout, &output.stderr);
                }
                cargo::from_run(output)
            }
            Err(message) => {
                Trial::BuildFailed(cargo::BuildFailure::from_stderr(message.as_bytes()))
            }
        };
        let suites = match trial {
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
        let binaries = binaries.filter(|names| names.len() == suites.len());
        Ok(Some(Run {
            suites,
            binaries,
            calls,
        }))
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
            incremental::redact(&mut first.calls);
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

    fn target(self, site: &Site) -> Target {
        Target {
            id: site.id.clone(),
            nth: self.nth,
            action: self.label().into(),
            prefix_bytes: match self.action {
                Action::PartialWrite(n) => Some(n),
                _ => None,
            },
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
    prefix: &mut incremental::Prefix,
    plan: Plan,
    report: &mut Report,
) -> Result<(), Failure> {
    session.check()?;
    let mut entry = Attempt {
        target: plan.target(probe.site),
        status: "passed".into(),
        failed_tests: vec![],
    };
    let mut key = probe.key.clone();
    if let Some(key) = &mut key {
        key.add("inject").add(serde_json::to_vec(&entry).unwrap());
    }
    let name = format!("{} {} {}", probe.site.id, plan.nth, plan.label());
    let i = plan.nth - 1;
    let (saved, hit) = incremental::lookup(&name, key, |value| {
        let expected = plan.expected(baseline)?;
        (*value == incremental::injection(&entry, prefix.digest(&baseline[..i]), &expected))
            .then_some(())
    });
    let mut result = Ok(());
    let mut elapsed = None;
    if hit.is_none() {
        let start = Instant::now();
        let trials = session.pair(Some(probe), Some((plan.nth, plan.action)), report);
        elapsed = Some(start.elapsed().as_millis() as u64);
        entry.status = match &trials {
            Err(_) => "interrupted",
            Ok(Err(status)) => status,
            Ok(Ok(run)) if !original.matches(&run.suites, run.binaries.as_deref()) => {
                "inventory_changed"
            }
            Ok(Ok(run)) if !plan.observed(baseline, &run.calls) => "unconfirmed",
            Ok(Ok(run)) if !run.succeeded() => {
                entry.failed_tests = run.failures(&mut session.row_bytes_left)?;
                "failed"
            }
            Ok(Ok(run)) => {
                session.cache.stage(saved, || {
                    incremental::injection(&entry, prefix.digest(&run.calls[..i]), &run.calls[i])
                });
                "passed"
            }
        }
        .to_owned();
        result = trials.map(|_| ());
    }
    report.timing.attempt_ms.push(elapsed);
    report.attempts.push(entry);
    result
}

impl Observation {
    pub(super) fn observed(id: &str, calls: &[Call]) -> Self {
        Self {
            id: id.to_owned(),
            status: "observed".into(),
            calls_sha256: resume::hex(&Sha256::digest(serde_json::to_vec(calls).unwrap())),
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
) -> Result<(Observation, Option<Vec<Call>>), Failure> {
    session.check()?;
    let site = probe.site;
    let (saved, hit) = incremental::lookup(
        &format!("{} observe", site.id),
        probe.key.clone(),
        |value| incremental::restore_observation(value, site, original.tests),
    );
    if let Some(calls) = hit {
        return Ok((Observation::observed(&site.id, &calls), Some(calls)));
    }
    let mut entry = Observation::observed(&site.id, &[]);
    entry.status = match session.pair(Some(probe), None, report)? {
        Err(status) => status,
        Ok(run) if !run.succeeded() || !original.matches(&run.suites, run.binaries.as_deref()) => {
            "baseline_changed"
        }
        Ok(run) if run.calls.is_empty() => "not_reached",
        Ok(run) => {
            if !run.calls.iter().enumerate().all(|(i, call)| {
                call.nth == i + 1 && matches!(call.outcome.as_str(), "returned" | "operation_error")
            }) {
                return Err(tool("inconsistent calls in fault observation"));
            }
            entry = Observation::observed(&site.id, &run.calls);
            if entry.successful > 0 {
                session
                    .cache
                    .stage(saved, || incremental::observation(&entry, &run.calls));
                return Ok((entry, Some(run.calls)));
            }
            "operation_error"
        }
    }
    .into();
    Ok((entry, None))
}

fn original(
    session: &mut Session<'_>,
    report: &mut Report,
    prior: Option<&resume::Previous>,
) -> Result<Option<Original>, Failure> {
    session.check()?;
    let (saved, hit) =
        incremental::lookup("original", session.cache.key.clone(), Original::restore);
    if let Some(original) = hit {
        report.original_tests = original.tests;
        resume::inventory(report, prior, &original.inventory)?;
        return Ok(Some(original));
    }
    let Ok(original) = session.pair(None, None, report)? else {
        report.incomplete("original Cargo results were unstable");
        return Ok(None);
    };
    report.original_tests = original.suites.iter().map(Suite::ran).sum();
    let succeeded = original.succeeded();
    let tests = Original::new(report.original_tests, original.suites, original.binaries);
    resume::inventory(report, prior, &tests.inventory)?;
    if !succeeded || report.original_tests == 0 {
        report.incomplete("original Cargo tests failed or none ran");
        return Ok(None);
    }
    session.cache.stage(saved, || tests.value());
    Ok(Some(tests))
}

pub(super) fn campaign(
    options: &Options,
    sandbox: &Sandbox,
    deadline: Instant,
    prior: Option<resume::Previous>,
    report: &mut Report,
    cache: &mut Campaign,
) -> Result<(), Failure> {
    let mut session = Session {
        options,
        sandbox,
        deadline,
        cache,
        row_bytes_left: MAX_BYTES,
    };
    let first = prior.as_ref().map_or(0, resume::Previous::first_site);
    let original = match original(&mut session, report, prior.as_ref()) {
        Ok(Some(original)) => original,
        Ok(None) => return Ok(()),
        Err(error) => {
            if error.0 == 124
                && let Some(prior) = prior
            {
                prior.restore(report);
            }
            return Err(error);
        }
    };
    if let Some(key) = &mut session.cache.key {
        key.add(serde_json::to_vec(&original).unwrap());
    }
    if let Some(prior) = prior {
        prior.restore(report);
        for row in &report.attempts {
            reserve_row_bytes(&mut session.row_bytes_left, row.target.id.len())?;
            for name in &row.failed_tests {
                reserve_row_bytes(&mut session.row_bytes_left, name.len())?;
            }
        }
        for target in &report.remaining {
            reserve_row_bytes(&mut session.row_bytes_left, target.id.len())?;
        }
    }
    // Completed sites need no more work. If the last site had outstanding
    // plans, observe it again before starting with its first unfinished plan.
    let selected: Vec<_> = report
        .sites
        .iter()
        .filter(|s| s.reason.is_none())
        .take(report.summary.selected)
        .skip(first)
        .cloned()
        .collect();
    let mut left = options.limit;
    for site in &selected {
        if left == 0 {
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
        let (observation, baseline) = observe(&mut session, &original, &probe, report)?;
        if !report.remaining.is_empty() && report.observations.last() != Some(&observation) {
            return Err((2, "observed calls changed since the saved run".into()));
        }
        let Some(baseline) = baseline else {
            report.observations.push(observation);
            continue;
        };
        if let Some(key) = &mut probe.key {
            key.add(serde_json::to_vec(&baseline).unwrap());
        }
        let plans = plans(&baseline, site.write, options);
        let offset = if report.remaining.is_empty() {
            reserve_row_bytes(&mut session.row_bytes_left, plans.len() * site.id.len())?;
            report.observations.push(observation);
            report.remaining = plans.iter().map(|plan| plan.target(site)).collect();
            0
        } else {
            let changed = || (2, "fault plans changed since the saved run".into());
            let offset = plans
                .len()
                .checked_sub(report.remaining.len())
                .ok_or_else(changed)?;
            if plans[offset..]
                .iter()
                .zip(&report.remaining)
                .any(|(plan, saved)| plan.target(site) != *saved)
            {
                return Err(changed());
            }
            offset
        };
        let mut prefix = incremental::Prefix::new();
        for &plan in &plans[offset..] {
            if left == 0 {
                report.incomplete(
                    "fault limit reached. Continue with --resume or narrow --id, --nth or --action",
                );
                return Ok(());
            }
            attempt(
                &mut session,
                &probe,
                &original,
                &baseline,
                &mut prefix,
                plan,
                report,
            )?;
            report.remaining.pop_front();
            left -= 1;
        }
    }
    session.check().map(|_| ())
}

#[cfg(test)]
mod tests;
