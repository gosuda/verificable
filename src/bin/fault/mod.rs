//! Black-box fault campaigns on copies of trusted Cargo workspaces.
mod events;
mod incremental;
mod options;
mod runner;
mod select;
mod source;

use crate::mutate::{cargo::BuildFailure, sandbox::Sandbox};
use options::{HELP, Options};
use serde::Serialize;
use source::Site;
use std::{ffi::OsString, time::Instant};

type Failure = (u8, String);

fn tool(message: impl Into<String>) -> Failure {
    (3, message.into())
}

#[derive(Debug, Default, Serialize)]
struct Summary {
    discovered: usize,
    held: usize,
    selected: usize,
    attempted: usize,
    injected: usize,
    passed: usize,
    failed: usize,
    not_reached: usize,
    incomplete: usize,
}

#[derive(Debug, Serialize)]
struct Observation {
    id: String,
    status: &'static str,
    calls: usize,
    successful: usize,
}

#[derive(Debug, Serialize)]
struct Attempt {
    id: String,
    nth: usize,
    action: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    prefix_bytes: Option<usize>,
    status: &'static str,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    failed_tests: Vec<String>,
}

#[derive(Debug, Default, Serialize)]
struct Report {
    status: &'static str,
    exit_code: u8,
    #[serde(flatten)]
    build: Option<BuildFailure>,
    summary: Summary,
    sites: Vec<Site>,
    original_tests: usize,
    observations: Vec<Observation>,
    attempts: Vec<Attempt>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    notes: Vec<String>,
}

impl Report {
    fn incomplete(&mut self, note: impl Into<String>) {
        self.summary.incomplete += 1;
        self.notes.push(note.into());
    }

    fn finish(&mut self, run: bool, error: Option<&Failure>) {
        let s = &self.summary;
        (self.status, self.exit_code) = match error {
            Some((124, _)) => ("timeout", 124),
            Some((2, _)) => ("input_error", 2),
            Some(_) => ("error", 3),
            None if !run => ("preview", 0),
            None if s.failed != 0 => ("failed", 7),
            None if s.incomplete != 0 || s.injected == 0 => ("incomplete", 8),
            None => ("tested", 6),
        };
        if let Some((_, reason)) = error {
            self.notes
                .push(reason.lines().next().unwrap_or_default().to_owned());
        }
    }

    fn print(&self, json: bool, cache: Option<&incremental::Campaign>) -> Result<(), Failure> {
        if json {
            let mut value = serde_json::to_value(self).map_err(|e| tool(e.to_string()))?;
            verificable::incremental::annotate(&mut value);
            // Check the output limit before committing evidence. Only the
            // decimal stored count can grow when the writes succeed.
            let reserve = if cache.is_some() {
                usize::MAX.ilog10() as usize
            } else {
                0
            };
            let mut result = value.to_string();
            if result.len() + reserve > 16 * 1024 * 1024 {
                return Err(tool("fault report exceeds 16 MiB. Narrow the scope"));
            }
            if let Some(cache) = cache {
                cache.store();
                verificable::incremental::annotate(&mut value);
                result = value.to_string();
            }
            println!("{result}");
            return Ok(());
        }
        if let Some(cache) = cache {
            cache.store();
        }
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
        for attempt in &self.attempts {
            println!(
                "{} --id {} --nth {} --action {}",
                attempt.status, attempt.id, attempt.nth, attempt.action
            );
            for name in &attempt.failed_tests {
                println!("  {name}");
            }
        }
        for note in &self.notes {
            println!("{note}");
        }
        if let Some(failure) = &self.build {
            failure.print_stderr();
        }
        let s = &self.summary;
        println!(
            "{} sites={} held={} selected={} attempted={} injected={} passed={} failed={} not_reached={} incomplete={}",
            self.status,
            s.discovered,
            s.held,
            s.selected,
            s.attempted,
            s.injected,
            s.passed,
            s.failed,
            s.not_reached,
            s.incomplete
        );
        Ok(())
    }
}

fn execute(
    options: &Options,
    report: &mut Report,
) -> Result<Option<incremental::Campaign>, Failure> {
    let deadline = Instant::now() + options.timeout;
    let root = std::env::current_dir().map_err(|e| tool(e.to_string()))?;
    let sandbox = Sandbox::new(&root).map_err(tool)?;
    let (sites, key) = incremental::discover(sandbox.pristine(), options)?;
    report.sites = sites;
    let sites: Vec<_> = report.sites.iter().filter(|s| s.reason.is_none()).collect();
    report.summary.discovered = sites.len();
    report.summary.held = report.sites.len() - sites.len();
    if !options.run {
        return Ok(None);
    }
    if sites.is_empty() {
        report.incomplete("no eligible fault sites");
        return Ok(None);
    }
    let selected: Vec<_> = sites.into_iter().take(options.limit).cloned().collect();
    report.summary.selected = selected.len();
    if !sandbox.pristine().join("Cargo.lock").is_file() {
        return Err((
            2,
            "fault --run requires a committed or generated Cargo.lock at the root".into(),
        ));
    }
    if report.summary.discovered > selected.len() {
        report.incomplete("site limit reached. Narrow --file, --id or --in-diff");
    }
    let mut cache = incremental::Campaign::new(key, sandbox.pristine(), &selected, report);
    runner::campaign(options, &sandbox, deadline, &selected, report, &mut cache)?;
    Ok(Some(cache))
}

pub(crate) fn run(args: Vec<OsString>) -> Result<(), Failure> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let json = args.iter().any(|a| a == "--json");
    let mut report = Report::default();
    let options = Options::parse(args);
    let run = options.as_ref().is_ok_and(|o| o.run);
    let result = options.and_then(|o| execute(&o, &mut report));
    report.finish(run, result.as_ref().err());
    // A later limit or unstable trial invalidates all new evidence,
    // including successful pairs from earlier in this campaign.
    let cache = result
        .as_ref()
        .ok()
        .and_then(Option::as_ref)
        .filter(|_| report.exit_code == 6 && verificable::incremental::active());
    report.print(json, cache)?;
    result?;
    if report.exit_code == 0 {
        Ok(())
    } else {
        Err((
            report.exit_code,
            format!("fault campaign {}", report.status),
        ))
    }
}
