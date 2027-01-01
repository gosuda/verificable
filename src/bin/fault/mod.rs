//! Black-box fault campaigns on copies of trusted Cargo workspaces.
mod events;
mod incremental;
mod members;
mod options;
mod report;
mod resume;
mod runner;
pub(crate) mod select;
mod source;

use crate::mutate::sandbox::Sandbox;
use options::{HELP, MAX_SECONDS, Options};
use report::{Attempt, Observation, Report, Target};
use serde_json::Value;
use sha2::{Digest, Sha256};
use source::Site;
use std::{
    ffi::OsString,
    time::{Duration, Instant},
};

pub(crate) const MAX_CALLS: usize = events::MAX_CALLS;

type Failure = (u8, String);

fn tool(message: impl Into<String>) -> Failure {
    (3, message.into())
}

fn execute(
    options: &Options,
    deadline: Instant,
    report: &mut Report,
) -> Result<Option<incremental::Campaign>, Failure> {
    if options.run && Instant::now() >= deadline {
        return Err((124, "fault campaign timed out".into()));
    }
    let root = std::env::current_dir().map_err(|e| tool(e.to_string()))?;
    let sandbox = Sandbox::new(&root).map_err(tool)?;
    // Snapshot external patch bytes once for both filtering and keying.
    let diff = options
        .diff
        .as_deref()
        .map(|path| select::read(path, 16 * 1024 * 1024))
        .transpose()?;
    let patch = diff
        .as_ref()
        .map(|text| <[u8; 32]>::from(Sha256::digest(text)));
    let workspace = options
        .run
        .then(|| verificable::incremental::workspace(sandbox.pristine()))
        .flatten();
    report.resume = workspace.map(|hash| resume::Identity::new(&root, hash, options, patch));
    // Reject a stale resume request before trying to parse changed sources
    // or asking Cargo to work with a changed manifest or lockfile.
    // A saved checkpoint and all successful pairs must be bound to the
    // actual toolchain, even on a hit that runs no cargo test at all.
    if options.run
        && verificable::incremental::active()
        && workspace.is_some()
        && let Err(error) =
            sandbox.prepare_cargo(deadline.saturating_duration_since(Instant::now()))
    {
        if error.kind() == std::io::ErrorKind::TimedOut {
            // Only an already matching local receipt may carry the earlier
            // failure forward. No trial can start on an unidentified toolchain.
            if let Some(path) = &options.resume
                && let Ok(prior) = resume::Previous::load(path, report)
            {
                prior.metadata_timeout(report, options.limit);
            }
            return Err((124, "fault campaign timed out".into()));
        }
        return Err(members::build_error(
            &mut report.build,
            error.to_string().as_bytes(),
        ));
    }
    let prior = options
        .resume
        .as_ref()
        .map(|p| resume::Previous::load(p, report))
        .transpose()?;
    match select::sites(
        &sandbox,
        options,
        diff.as_deref(),
        deadline,
        &mut report.build,
    ) {
        Ok(sites) => report.discover(sites),
        Err(error) => {
            if error.0 == 124
                && let Some(prior) = prior
            {
                prior.metadata_timeout(report, options.limit);
            }
            return Err(error);
        }
    }
    if !options.run {
        return Ok(None);
    }
    if let Some(saved) = &prior {
        saved.validate_sites(&report.sites)?;
    }
    report.select(
        prior.as_ref().map_or(0, resume::Previous::first_site),
        options.limit,
    );
    if report.summary.eligible == 0 {
        report.incomplete("no eligible fault sites");
        return Ok(None);
    }
    if !sandbox.pristine().join("Cargo.lock").is_file() {
        return Err((
            2,
            "fault --run requires a committed or generated Cargo.lock at the root".into(),
        ));
    }
    let mut cache = incremental::Campaign::new(options, workspace, patch, report);
    runner::campaign(options, &sandbox, deadline, prior, report, &mut cache)?;
    Ok(Some(cache))
}

fn collect(
    args: Vec<OsString>,
    deadline: Instant,
) -> (Report, Result<Option<incremental::Campaign>, Failure>) {
    let start = Instant::now();
    let mut report = Report::default();
    let options = Options::parse(args);
    let run = options.as_ref().is_ok_and(|o| o.run);
    let result = options.and_then(|o| execute(&o, deadline.min(start + o.timeout), &mut report));
    report.finish(run, result.as_ref().err());
    report.timing.elapsed_ms = start.elapsed().as_millis() as u64;
    // A later limit or unstable trial invalidates all new evidence,
    // including successful pairs from earlier in this campaign.
    let result = result
        .map(|cache| cache.filter(|_| report.exit_code == 6 && verificable::incremental::active()));
    (report, result)
}

/// Collect the same JSON without printing it. A timeout, failed trial or
/// invalid input still has a report. Only serialization errors have none.
pub(crate) fn for_check(args: Vec<OsString>, deadline: Instant) -> Result<Value, Failure> {
    let (report, result) = collect(args, deadline);
    report.json(result.as_ref().ok().and_then(Option::as_ref), false)
}

pub(crate) fn run(args: Vec<OsString>) -> Result<(), Failure> {
    if args.len() == 1 && matches!(args[0].to_str(), Some("--help" | "-h")) {
        println!("{HELP}");
        return Ok(());
    }
    let deadline = Instant::now() + Duration::from_secs(MAX_SECONDS as u64);
    let (code, status) = if args.iter().any(|a| a == "--json") {
        let (report, result) = collect(args, deadline);
        let value = report.json(result.as_ref().ok().and_then(Option::as_ref), true)?;
        println!("{value}");
        let code = value["exit_code"].as_u64().unwrap() as u8;
        if matches!(code, 2 | 3 | 124)
            && let Some(message) = value["notes"]
                .as_array()
                .and_then(|notes| notes.last())
                .and_then(Value::as_str)
        {
            return Err((code, message.to_owned()));
        }
        (code, value["status"].as_str().unwrap().to_owned())
    } else {
        let (report, result) = collect(args, deadline);
        if let Ok(Some(cache)) = &result {
            cache.store();
        }
        report.print();
        if report.exit_code != 7 {
            result?;
        }
        (report.exit_code, report.status.to_owned())
    };
    if code == 0 {
        Ok(())
    } else {
        Err((code, format!("fault campaign {status}")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_expired_outer_deadline_stops_a_check_without_waiting_for_the_request_timeout() {
        let args = ["--run", "--workspace", "--json", "--timeout", "180"].map(Into::into);
        let report = for_check(args.to_vec(), Instant::now()).unwrap();
        assert_eq!(report["status"], "timeout");
        assert_eq!(report["exit_code"], 124);
        assert_eq!(report["timed_out"], true);
        assert_eq!(report["summary"]["incomplete"], 1);
        assert_eq!(report["summary"]["injected"], 0);
    }
}
