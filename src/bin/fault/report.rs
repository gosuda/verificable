use super::{Failure, Site, incremental, resume, tool};
use crate::mutate::cargo::BuildFailure;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) const MAX_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Default, Serialize)]
pub(super) struct Summary {
    found: usize,
    pub eligible: usize,
    // Preserve this field for consumers of the original fault report.
    discovered: usize,
    held: usize,
    skipped_by_reason: BTreeMap<String, usize>,
    pub selected: usize,
    reached: usize,
    tested: usize,
    planned: usize,
    attempted: usize,
    interrupted: usize,
    injected: usize,
    passed: usize,
    failed: usize,
    not_reached: usize,
    incomplete: usize,
    remaining: usize,
    unobserved: usize,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Observation {
    pub id: String,
    pub status: String,
    pub calls: usize,
    pub successful: usize,
    pub calls_sha256: String,
}

#[derive(Debug, Serialize, Deserialize, PartialEq, Eq)]
pub(super) struct Target {
    pub id: String,
    pub nth: usize,
    pub action: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefix_bytes: Option<usize>,
}

#[derive(Debug, Serialize, Deserialize)]
pub(super) struct Attempt {
    #[serde(flatten)]
    pub target: Target,
    pub status: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub failed_tests: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Timing {
    pub elapsed_ms: u64,
    // One entry per attempt. Prior results and cache hits took no new pair.
    pub attempt_ms: Vec<Option<u64>>,
}

#[derive(Debug, Default, Serialize)]
pub(super) struct Report {
    pub status: &'static str,
    pub exit_code: u8,
    pub timed_out: bool,
    #[serde(flatten)]
    pub build: Option<BuildFailure>,
    pub summary: Summary,
    pub sites: Vec<Site>,
    pub original_tests: usize,
    pub observations: Vec<Observation>,
    pub attempts: Vec<Attempt>,
    pub remaining: VecDeque<Target>,
    unobserved: Vec<String>,
    pub timing: Timing,
    pub resume: Option<resume::Identity>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
}

impl Report {
    pub fn discover(&mut self, sites: Vec<Site>) {
        let s = &mut self.summary;
        s.found = sites.len();
        for reason in sites.iter().filter_map(|site| site.reason.as_ref()) {
            *s.skipped_by_reason.entry(reason.clone()).or_default() += 1;
            s.held += 1;
        }
        s.eligible = s.found - s.held;
        s.discovered = s.eligible;
        self.sites = sites;
    }

    pub fn incomplete(&mut self, note: impl Into<String>) {
        self.summary.incomplete += 1;
        self.notes.push(note.into());
    }

    pub fn select(&mut self, first: usize, limit: usize) {
        self.summary.selected = first.saturating_add(limit).min(self.summary.eligible);
    }

    // Recompute totals from the combined rows. Never add counters from a
    // previous JSON document or count an interrupted plan twice on resume.
    pub fn finish(&mut self, run: bool, error: Option<&Failure>) {
        if matches!(error, Some((2, _))) {
            // A changed observation can invalidate the last site after the
            // receipt and original inventory matched. Give it no credit.
            self.resume = None;
            self.observations.clear();
            self.attempts.clear();
            self.remaining.clear();
            self.timing.attempt_ms.clear();
        }
        if run {
            if self.summary.selected < self.summary.eligible && !matches!(error, Some((2, _))) {
                self.incomplete("site limit reached. Continue with --resume or narrow --file, --id or --in-diff");
            }
            self.unobserved = self
                .sites
                .iter()
                .filter(|s| s.reason.is_none())
                .skip(self.observations.len())
                .map(|s| s.id.clone())
                .collect();
        }
        self.timed_out = matches!(error, Some((124, _)));
        let s = &mut self.summary;
        s.remaining = self.remaining.len();
        s.unobserved = self.unobserved.len();
        // A successful observation can have zero matching plans after
        // --nth or --action. Rebuild its note even on a continuation.
        let planned: BTreeSet<_> = self
            .attempts
            .iter()
            .map(|a| &a.target)
            .chain(&self.remaining)
            .map(|t| &t.id)
            .collect();
        for obs in &self.observations {
            if obs.status == "observed" && !planned.contains(&obs.id) {
                self.notes
                    .push(format!("no matching successful call at {}", obs.id));
                s.incomplete += 1;
            }
            s.reached += usize::from(obs.calls > 0);
            s.not_reached += usize::from(obs.status == "not_reached");
            s.incomplete += usize::from(obs.status != "observed");
        }
        let mut tested = BTreeSet::new();
        s.attempted = self.attempts.len();
        for attempt in &self.attempts {
            match attempt.status.as_str() {
                "passed" => s.passed += 1,
                "failed" => s.failed += 1,
                _ => {
                    s.interrupted += usize::from(attempt.status == "interrupted");
                    s.incomplete += 1;
                    continue;
                }
            }
            tested.insert(&attempt.target.id);
        }
        s.injected = s.passed + s.failed;
        s.tested = tested.len();
        // An interrupted trial is both attempted and still outstanding.
        s.planned = s.attempted - s.interrupted + s.remaining;
        if self.timed_out && s.interrupted == 0 {
            s.incomplete += 1;
        }
        (self.status, self.exit_code) = match error {
            Some((124, _)) if s.failed > 0 => ("failed", 7),
            Some((124, _)) => ("timeout", 124),
            Some((2, _)) => ("input_error", 2),
            Some(_) => ("error", 3),
            None if !run => ("preview", 0),
            None if s.failed != 0 => ("failed", 7),
            None if s.incomplete != 0
                || s.injected == 0
                || s.remaining != 0
                || s.unobserved != 0 =>
            {
                ("incomplete", 8)
            }
            None => ("tested", 6),
        };
        if let Some((_, reason)) = error {
            self.notes
                .push(reason.lines().next().unwrap_or_default().to_owned());
        }
    }

    pub fn json(
        &self,
        cache: Option<&incremental::Campaign>,
        standalone: bool,
    ) -> Result<Value, Failure> {
        let mut value = serde_json::to_value(self).map_err(|e| tool(e.to_string()))?;
        if standalone {
            verificable::incremental::annotate(&mut value);
        }
        // Only the decimal stored count can grow when the writes succeed.
        let reserve = if cache.is_some() {
            usize::MAX.ilog10() as usize
        } else {
            0
        };
        if value.to_string().len() + reserve > MAX_BYTES {
            return Err(tool("fault report exceeds 16 MiB. Narrow the scope"));
        }
        if let Some(cache) = cache {
            cache.store();
            if standalone {
                verificable::incremental::annotate(&mut value);
            }
        }
        if self.resume.is_some()
            && matches!(self.exit_code, 3 | 7 | 8 | 124)
            && (!self.remaining.is_empty() || !self.unobserved.is_empty())
            && !self.observations.is_empty()
        {
            resume::checkpoint(&mut value);
        }
        Ok(value)
    }

    pub fn print(&self) {
        for site in &self.sites {
            println!(
                "{} {}:{} {} {}",
                site.reason.as_deref().unwrap_or("candidate"),
                site.file,
                site.line,
                site.function,
                site.id
            );
        }
        for entry in &self.observations {
            println!(
                "{} {} calls={} successful={}",
                entry.status, entry.id, entry.calls, entry.successful
            );
        }
        for (attempt, elapsed) in self.attempts.iter().zip(&self.timing.attempt_ms) {
            let target = &attempt.target;
            let timing = elapsed.map_or_else(|| "reused".into(), |ms| format!("elapsed_ms={ms}"));
            println!(
                "{} {timing} --id {} --nth {} --action {}",
                attempt.status, target.id, target.nth, target.action
            );
            for name in &attempt.failed_tests {
                println!("  {name}");
            }
        }
        for target in &self.remaining {
            println!(
                "remaining --id {} --nth {} --action {}",
                target.id, target.nth, target.action
            );
        }
        for id in &self.unobserved {
            println!("unobserved {id}");
        }
        for note in &self.notes {
            println!("{note}");
        }
        if let Some(failure) = &self.build {
            failure.print_stderr();
        }
        let s = &self.summary;
        for (reason, count) in &s.skipped_by_reason {
            println!("skipped={count} {reason}");
        }
        println!(
            "{} found={} eligible={} reached={} tested={} sites={} held={} selected={} planned={} attempted={} interrupted={} injected={} passed={} failed={} not_reached={} incomplete={} remaining={} unobserved={} timed_out={} elapsed_ms={}",
            self.status,
            s.found,
            s.eligible,
            s.reached,
            s.tested,
            s.discovered,
            s.held,
            s.selected,
            s.planned,
            s.attempted,
            s.interrupted,
            s.injected,
            s.passed,
            s.failed,
            s.not_reached,
            s.incomplete,
            s.remaining,
            s.unobserved,
            self.timed_out,
            self.timing.elapsed_ms
        );
    }
}
