//! Start the test program and read its events. A result counts only when the
//! program reports it, never because it exited with success.
use super::{
    Failure, Kind, Method, MethodRun, MethodStatus,
    calls::Events,
    harness::choices::{self, PANIC},
};
use crate::{Error, dependencies, process::Runner};
use serde_json::Value;
use std::{
    cell::OnceCell,
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

/// The nightly that the proof tools also use. Its Miri is known to work.
pub(super) const NIGHTLY: &str = "nightly-2026-11-25";
const NO_MIRI: &str = "Miri is not installed. Run rustup toolchain install nightly-2026-11-25 --profile minimal --component miri,rust-src";

/// Starts the user's output from the lines that carry events.
const MARK: &str = "@verificable-event ";

/// Windows limits a command line to 32,767 characters.
const ARGUMENTS: usize = 30_000;

pub(super) struct Executable<'a> {
    pub runner: &'a Runner<'a>,
    /// The Cargo workspace of the program.
    pub dir: PathBuf,
    /// The native executable. For a program that only Miri runs, it is
    /// another one with the same functions.
    pub program: PathBuf,
    /// The first choice of every input selects one of the async methods.
    pub overlapping: bool,
    pub seed: u64,
    /// Length of the user's file. Later lines hold generated checks.
    pub lines: usize,
    /// Collect event digests only for ordinary explorations that may be measured.
    pub coverage: Option<super::coverage::Build<'a>>,
    /// Why Miri cannot run, or None when it can.
    pub miri: OnceCell<Option<String>>,
}

/// Everything one start of the program recorded.
#[derive(Default)]
struct Record {
    /// The input that was running last.
    case: Option<Value>,
    /// The last event that is not an input.
    last: Option<Value>,
    /// Inputs that satisfied `requires` and passed.
    accepted: Vec<String>,
}

impl Record {
    fn read<'t>(lines: impl Iterator<Item = &'t str>) -> Self {
        let mut record = Self::default();
        let mut previous: Option<(String, u64)> = None;
        for line in lines {
            // A killed program can leave an incomplete last line.
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            let inputs = event["inputs"].as_u64().unwrap_or_default();
            if let Some((replay, before)) = previous.take()
                && inputs == before + 1
            {
                record.accepted.push(replay);
            }
            if event["event"] == "case" {
                previous = Some((text(&event, "replay"), inputs));
                record.case = Some(event);
            } else {
                record.last = Some(event);
            }
        }
        record
    }
}

/// How one start of the program ended.
enum End {
    /// It wrote a final event.
    Reported(Value),
    /// It failed while running the input in this event, or after it.
    Died {
        case: Value,
        kind: Kind,
        message: String,
        /// Every input had finished. The counts in `case` include them all.
        finished: bool,
    },
    /// Miri cannot interpret an operation the function needs.
    Refused(String),
}

/// What a method concluded about one function.
pub(super) struct Finding {
    pub run: MethodRun,
    pub failure: Option<Failure>,
    /// Set when no conclusion was possible. A failure can still be present.
    pub error: Option<Error>,
    /// Inputs that passed, for a method that repeats them.
    pub accepted: Vec<String>,
    /// Passing runs in which no call overlapped or no call was dropped.
    pub idle: u64,
    /// A future is not Send, so its calls only switched at an await.
    pub local: bool,
    /// Terminal counters and, on a failed guard, the original site's index.
    pub calls: Option<Events>,
}

impl Finding {
    pub fn new(method: Method) -> Self {
        Self {
            run: MethodRun::new(method),
            failure: None,
            error: None,
            accepted: Vec::new(),
            idle: 0,
            local: false,
            calls: None,
        }
    }

    fn missing(&mut self, reason: String) {
        self.run.status = MethodStatus::Missing;
        self.run.reason = Some(reason);
    }

    fn count(&mut self, event: &Value) {
        self.run.inputs += event["inputs"].as_u64().unwrap_or_default();
        self.run.filtered += event["filtered"].as_u64().unwrap_or_default();
        self.run.attempts += event["attempts"].as_u64().unwrap_or_default();
        self.run.duplicates += event["duplicates"].as_u64().unwrap_or_default();
        self.run.guided += event["guided"].as_u64().unwrap_or_default();
        self.run.unchecked += event["unchecked"].as_u64().unwrap_or_default();
    }
}

/// A panic that cannot unwind aborts the program. The standard library uses
/// it when a caller breaks the safety condition of an unsafe function.
fn fatal(log: &str) -> Option<(Option<Kind>, String)> {
    if !log.contains("non-unwinding panic") {
        return None;
    }
    let message = log.lines().rev().find_map(|l| l.strip_prefix(PANIC))?;
    let kind = match message.starts_with("unsafe precondition(s) violated") {
        true => Kind::UndefinedBehavior,
        false => Kind::Crashed,
    };
    Some((Some(kind), message.chars().take(300).collect()))
}

const LOST: &str = "the test program ended before it ran an input";
pub(super) const MISSED_PROBES: &str = "the attempt budget ended before all requires boundary probes ran. Increase the number of cases";

/// Split arguments that do not fit in one command line.
fn batches(tokens: &[String]) -> Vec<&[String]> {
    let mut all = Vec::new();
    let (mut start, mut size) = (0, 0);
    for (i, token) in tokens.iter().enumerate() {
        if size + token.len() + 1 > ARGUMENTS && i > start {
            all.push(&tokens[start..i]);
            (start, size) = (i, 0);
        }
        size += token.len() + 1;
    }
    all.push(&tokens[start..]);
    all
}

/// Evenly spaced inputs, always with the first and the last.
fn sample(accepted: &[String], count: usize) -> Vec<String> {
    match accepted.len() {
        n if n <= count => accepted.to_vec(),
        n if count > 1 => (0..count)
            .map(|i| accepted[i * (n - 1) / (count - 1)].clone())
            .collect(),
        _ => accepted[..count].to_vec(),
    }
}

impl Executable<'_> {
    fn fresh_events(&self, name: &str) -> Result<PathBuf, Error> {
        let path = self.runner.dir.join(name);
        if let Err(error) = fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            return Err(error.into());
        }
        Ok(path)
    }

    fn start(
        &self,
        method: Method,
        index: usize,
        arguments: &[&str],
    ) -> Result<(End, Vec<String>), (Error, Option<Value>)> {
        let native = method != Method::Miri;
        let sink = if native {
            "../events.jsonl"
        } else {
            MARK.trim()
        };
        let (number, seed) = (index.to_string(), self.seed.to_string());
        let mut all = vec![number.as_str(), sink, seed.as_str()];
        all.extend(arguments);
        let (result, output) = if native {
            let path = self.fresh_events("events.jsonl").map_err(|e| (e, None))?;
            let result = self.runner.run_subject("test", &self.program, &all);
            let output = fs::read_to_string(&path).unwrap_or_default();
            if let Some(build) = &self.coverage
                && arguments.first() == Some(&"explore")
                && result.is_ok()
            {
                build.record(index, method, &output);
            }
            (result, output)
        } else {
            let mut command = vec!["run", "--locked", "--offline", "--"];
            command.extend(all);
            let result = self.cargo_miri("miri", &command);
            (result, self.log("miri"))
        };
        let record = match native {
            true => Record::read(output.lines()),
            false => Record::read(output.lines().filter_map(|l| l.strip_prefix(MARK))),
        };
        let succeeded = result.is_ok();
        let (kind, message) = match result {
            Ok(()) => (Kind::Crashed, "exited before it finished".to_owned()),
            Err(Error::Tool {
                status, diagnostic, ..
            }) => {
                let log = if native { self.log("test") } else { output };
                let miri = (!native).then(|| self.diagnose(&log)).flatten();
                match fatal(&log).or(miri) {
                    Some((Some(kind), message)) => (kind, message),
                    Some((None, message)) => return Ok((End::Refused(message), Vec::new())),
                    None => {
                        // An earlier input can have panicked and passed.
                        let mut lines = diagnostic.lines().rev();
                        let own =
                            |l: &&str| l.starts_with(PANIC) || l.starts_with("note: run with");
                        let detail = lines.find(|l| !l.trim().is_empty() && !own(l));
                        let detail: String = detail.unwrap_or_default().chars().take(300).collect();
                        (Kind::Crashed, format!("{status}. {detail}"))
                    }
                }
            }
            Err(error) => return Err((error, record.case)),
        };
        match (record.last, record.case) {
            (Some(event), _) if event["event"] == "unchecked" => Err((
                Error::Evidence("the test program was built without overflow checks or debug assertions. A Cargo setting outside the workspace turned them off".into()),
                None,
            )),
            // Code can still run after the last input, for example when a
            // thread drops its values. A program that dies there did not pass.
            (Some(event), Some(case))
                if !succeeded
                    && matches!(event["event"].as_str(), Some("done" | "survived")) =>
            {
                let mut last = event;
                last["replay"] = case["replay"].clone();
                let end = End::Died {
                    case: last,
                    kind,
                    message: format!("{message}, after the last input had finished"),
                    finished: true,
                };
                Ok((end, record.accepted))
            }
            (Some(event), _) => Ok((End::Reported(event), record.accepted)),
            (None, Some(case)) => {
                let end = End::Died {
                    case,
                    kind,
                    message,
                    finished: false,
                };
                Ok((end, record.accepted))
            }
            (None, None) => Err((Error::Evidence(format!("{LOST} ({message})")), None)),
        }
    }

    fn cargo_miri(&self, log: &'static str, arguments: &[&str]) -> Result<(), Error> {
        let mut all = vec!["run", NIGHTLY, "cargo", "miri"];
        all.extend(arguments);
        self.runner.run(&self.dir, log, "rustup", &all).map(drop)
    }

    fn log(&self, name: &str) -> String {
        let bytes = fs::read(self.runner.dir.join(format!("{name}.log"))).unwrap_or_default();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    /// Missing Miri and undefined behavior both exit 1, so check first. This
    /// installs nothing. `cargo miri setup` could, if the sources were absent.
    fn miri(&self) -> Result<&Option<String>, Error> {
        if let Some(known) = self.miri.get() {
            return Ok(known);
        }
        let missing = |result: Result<(), Error>| match result {
            Err(error @ Error::Timeout(_)) => Err(error),
            other => Ok(other.is_err()),
        };
        let sysroot = ["run", NIGHTLY, "rustc", "--print", "sysroot"];
        let found = self
            .runner
            .run(self.runner.dir, "miri-sysroot", "rustup", &sysroot);
        let library =
            Path::new(self.log("miri-sysroot").trim()).join("lib/rustlib/src/rust/library");
        let absent = missing(found.map(drop))?
            || !library.join("std/Cargo.toml").is_file()
            || missing(self.cargo_miri("miri-version", &["--version"]))?;
        if !absent {
            self.vendor(&library.join("vendor"))?;
        }
        let reason = if absent {
            Some(NO_MIRI.to_owned())
        } else if missing(self.cargo_miri("miri-setup", &["setup"]))? {
            let log = self.log("miri-setup");
            let error = log.lines().find_map(|line| line.strip_prefix("error: "));
            let last = log.lines().rev().find(|line| !line.trim().is_empty());
            Some(format!(
                "cargo miri setup failed: {}",
                error.or(last).unwrap_or_default()
            ))
        } else {
            None
        };
        Ok(self.miri.get_or_init(|| reason))
    }

    /// Miri compiles the standard library once and keeps it in its own cache.
    /// The crates that std depends on come with its sources, so this works
    /// offline and without the caller's Cargo settings.
    fn vendor(&self, crates: &Path) -> Result<(), Error> {
        let home = self.dir.join(dependencies::HOME);
        // A JSON string is also a TOML string.
        let crates = Value::from(crates.to_string_lossy());
        let settings = format!(
            "[source.crates-io]\nreplace-with = \"rust-src\"\n\n\
             [source.rust-src]\ndirectory = {crates}\n"
        );
        fs::create_dir_all(&home)?;
        fs::write(home.join("config.toml"), settings)?;
        Ok(())
    }

    /// The first error Miri printed. No kind means that it cannot continue
    /// for a reason that says nothing about the function.
    fn diagnose(&self, log: &str) -> Option<(Option<Kind>, String)> {
        let start = log.find("\nerror: ")? + "\nerror: ".len();
        let error = &log[start..];
        let first = error.lines().next()?;
        // The error itself can be inside the standard library. Name the
        // first line of the user's file in the backtrace.
        let line = error.split("subject.rs:").skip(1).find_map(|rest| {
            let digits = rest.split(|c: char| !c.is_ascii_digit()).next()?;
            digits
                .parse::<usize>()
                .ok()
                .filter(|line| *line <= self.lines)
        });
        let place = line.map_or(String::new(), |line| format!(" (line {line})"));
        if let Some(message) = first.strip_prefix("Undefined Behavior: ") {
            let note = match error.contains("rules it violated are still experimental") {
                true => ". This rule for references is still experimental in Miri",
                false => "",
            };
            Some((
                Some(Kind::UndefinedBehavior),
                format!("{message}{place}{note}"),
            ))
        } else if first.starts_with("abnormal termination") {
            Some((Some(Kind::Crashed), format!("{first}{place}")))
        } else {
            Some((None, format!("Miri stopped: {first}{place}")))
        }
    }

    /// Fill in the input without running the function.
    fn describe(&self, index: usize, failure: &mut Failure) {
        let show = ["show", failure.replay.as_str()];
        if let Ok((End::Reported(event), _)) = self.start(Method::Pbt, index, &show)
            && event["event"] == "input"
        {
            failure.input = fields(&event["input"]);
            // Shrinking drops choices that equal the simplest value.
            failure.replay = text(&event, "replay");
        }
    }

    /// Each start runs simpler inputs until one kills the program again.
    fn reduce(&self, method: Method, index: usize, first: String, kind: Kind) -> (String, bool) {
        let limit = Instant::now() + Duration::from_secs(60);
        let mut replay = first;
        'again: loop {
            let Some(choices) = choices::decode(&replay) else {
                return (replay, false);
            };
            let candidates: Vec<_> = choices::simpler(&choices)
                .map(|c| choices::encode(&c))
                .collect();
            if candidates.is_empty() {
                return (replay, true);
            }
            for batch in batches(&candidates) {
                if Instant::now() > limit {
                    return (replay, false);
                }
                let mut arguments = vec!["try"];
                arguments.extend(batch.iter().map(String::as_str));
                match self.start(method, index, &arguments) {
                    // Every candidate of this batch finished.
                    Ok((End::Reported(_) | End::Died { finished: true, .. }, _)) => {}
                    Ok((
                        End::Died {
                            case, kind: next, ..
                        },
                        _,
                    )) if next == kind => {
                        replay = text(&case, "replay");
                        continue 'again;
                    }
                    _ => return (replay, false),
                }
            }
            return (replay, true);
        }
    }

    /// The method that a recorded input belongs to.
    pub fn method(&self, token: &str) -> Method {
        let choices = choices::decode(token).unwrap_or_default();
        match choices.first() {
            Some(1) if self.overlapping => Method::Schedules,
            Some(2..) if self.overlapping => Method::Cancellation,
            _ => Method::Pbt,
        }
    }

    pub(super) fn exploration(&self, method: Method) -> (&'static str, &'static str, &'static str) {
        match method {
            Method::Schedules => ("v1-01", "0", "scheduled"),
            Method::Cancellation => ("v1-02", "0", "scheduled"),
            _ if self.overlapping => ("v1-00", "65536", "single"),
            _ => ("v1-", "65536", "single"),
        }
    }

    /// Repeat the generator in a fresh process. Keep both the original log
    /// and the original outcome, even if the instrumented program fails.
    pub fn measure(&self, method: Method, index: usize, cases: usize) -> Result<String, Error> {
        let (fixed, limit, order) = self.exploration(method);
        let path = self.fresh_events("coverage-events.jsonl")?;
        self.runner.run_subject(
            "coverage-test",
            &self.program,
            &[
                &index.to_string(),
                "../coverage-events.jsonl",
                &self.seed.to_string(),
                "measure",
                &cases.to_string(),
                limit,
                fixed,
                order,
            ],
        )?;
        Ok(dependencies::sha256(&fs::read(path)?))
    }

    pub fn explore(&self, method: Method, index: usize, cases: usize) -> Finding {
        let mut finding = Finding::new(method);
        let (fixed, limit, order) = self.exploration(method);
        let arguments = ["explore", &cases.to_string(), limit, fixed, order];
        self.conclude(index, &arguments, true, &mut finding);
        if finding.run.status == MethodStatus::Passed
            && let Some(reason) = Self::shortfall(&finding.run, cases, finding.idle)
        {
            finding.missing(reason);
        }
        finding
    }

    pub(super) fn shortfall(run: &MethodRun, cases: usize, idle: u64) -> Option<String> {
        let method = run.method;
        let (inputs, filtered) = (run.inputs, run.filtered);
        let what = match method {
            Method::Schedules => "had overlapping calls and a checked contract",
            Method::Cancellation => "dropped a call before it finished",
            _ => "ran",
        };
        if !run.exhaustive && inputs < cases as u64 {
            let mut reason = format!(
                "only {inputs} of {cases} required inputs {what}. requires rejected {filtered} others"
            );
            if method != Method::Pbt {
                reason.push_str(&format!(" and {idle} ran without it"));
            }
            if run.unchecked > 0 {
                reason.push_str(&format!(
                    ". ensures could not be checked in {}, because another call held a lock that it reads",
                    run.unchecked
                ));
            }
            Some(reason)
        } else if inputs == 0 {
            Some(format!("requires rejected all {filtered} possible inputs"))
        } else if method == Method::Schedules && run.orders < Some(2) {
            Some("the calls overlapped in one order only".into())
        } else {
            None
        }
    }

    /// Repeat inputs that passed natively, under Miri.
    pub fn interpret(
        &self,
        index: usize,
        accepted: &[String],
        exhaustive: bool,
        cases: usize,
    ) -> Finding {
        let mut finding = Finding::new(Method::Miri);
        // One argument of a command cannot be longer. Such inputs are rare.
        let short = accepted.iter().filter(|token| token.len() < ARGUMENTS);
        let short: Vec<_> = short.cloned().collect();
        let tokens = sample(&short, cases);
        if tokens.is_empty() {
            finding.missing("no input that Miri could repeat passed the other tests".into());
            return finding;
        }
        if !self.ready(&mut finding) {
            return finding;
        }
        for batch in batches(&tokens) {
            let mut arguments = vec!["run", "200"];
            arguments.extend(batch.iter().map(String::as_str));
            self.conclude(index, &arguments, true, &mut finding);
            if finding.run.status != MethodStatus::Passed {
                return finding;
            }
        }
        finding.run.exhaustive = exhaustive && tokens.len() == accepted.len();
        if finding.run.inputs < tokens.len() as u64 {
            finding.missing(
                "some inputs did not run again, so the function is not deterministic".into(),
            );
        }
        finding
    }

    fn ready(&self, finding: &mut Finding) -> bool {
        match self.miri() {
            Ok(None) => return true,
            Ok(Some(reason)) => finding.missing(reason.clone()),
            Err(error) => {
                finding.run.status = MethodStatus::TimedOut;
                finding.error = Some(error);
            }
        }
        false
    }

    /// Run one recorded input. Passing it says nothing about other inputs.
    pub fn replay(&self, method: Method, index: usize, token: &str) -> Finding {
        let mut finding = Finding::new(method);
        if method == Method::Miri && !self.ready(&mut finding) {
            return finding;
        }
        self.conclude(index, &["run", "0", token], false, &mut finding);
        if finding.run.status == MethodStatus::Passed {
            finding.missing(match finding.run.inputs {
                0 if finding.run.unchecked > 0 => {
                    "ensures could not be checked for the replayed input, because another call held a lock that it reads".into()
                }
                0 => "requires now rejects the replayed input".into(),
                _ => "the replayed input passes. Run without --replay to test the function".into(),
            });
        }
        finding
    }

    /// Confirm the input and failure in a new process. A different guard
    /// site or different arguments at that site do not reproduce the failure.
    fn again(
        &self,
        index: usize,
        failure: &mut Failure,
        calls: Option<&Events>,
    ) -> Result<bool, Error> {
        let (end, _) = self
            .start(failure.method, index, &["run", "0", &failure.replay])
            .map_err(|(error, _)| error)?;
        Ok(match end {
            End::Reported(event) if event["replay"] == failure.replay => {
                match event["event"].as_str() {
                    Some("fail") => {
                        event["kind"] == failure.kind.as_str()
                            && event["reproduced"] == true
                            && calls.is_none_or(|original| {
                                fields(&event["input"]) == failure.input
                                    && original.reproduced(&event)
                            })
                    }
                    Some("slow") => failure.kind == Kind::TimedOut,
                    _ => false,
                }
            }
            End::Died {
                case,
                kind,
                message,
                finished,
            } if kind == failure.kind && case["replay"] == failure.replay => {
                // The simpler input can break another line.
                if !finished {
                    failure.message = message;
                }
                true
            }
            _ => false,
        })
    }

    fn conclude(&self, index: usize, arguments: &[&str], shrink: bool, finding: &mut Finding) {
        let method = finding.run.method;
        let (end, accepted) = match self.start(method, index, arguments) {
            Ok(end) => end,
            Err((error, case)) => {
                finding.missing(match &case {
                    Some(case) => format!("stopped while running input {}", text(case, "replay")),
                    None => "stopped before it ran an input".into(),
                });
                if let Error::Timeout(_) = error {
                    finding.run.status = MethodStatus::TimedOut;
                }
                finding.count(&case.unwrap_or_default());
                finding.error = Some(error);
                return;
            }
        };
        finding.accepted = accepted;
        let mut failure = Failure {
            kind: Kind::Crashed,
            method,
            message: String::new(),
            input: Vec::new(),
            result: None,
            order: Vec::new(),
            replay: String::new(),
            shrunk: false,
            reproduced: true,
        };
        match end {
            End::Refused(reason) => return finding.missing(reason),
            End::Reported(event) => {
                finding.calls = match Events::read(&event) {
                    Ok(events) => events,
                    Err(error) => {
                        finding.error = Some(error);
                        return;
                    }
                };
                finding.count(&event);
                finding.run.exhaustive = event["exhaustive"] == true;
                finding.idle = event["idle"].as_u64().unwrap_or_default();
                finding.local = event["local"] == true;
                if matches!(method, Method::Schedules | Method::Cancellation) {
                    finding.run.orders = event["orders"].as_u64();
                }
                if method == Method::Cancellation {
                    finding.run.waits = event["waits"].as_u64();
                    finding.run.dropped_waits = event["dropped"].as_u64();
                }
                failure.replay = text(&event, "replay");
                match event["event"].as_str() {
                    Some("unavailable") => return finding.missing(text(&event, "reason")),
                    Some("done") if event["missed_probes"] == true => {
                        return finding.missing(MISSED_PROBES.into());
                    }
                    Some("done") => {
                        finding.run.status = MethodStatus::Passed;
                        return;
                    }
                    Some("fail") => {
                        let Some(kind) = event["kind"].as_str().and_then(Kind::parse) else {
                            finding.error = Some(Error::Evidence("unknown test failure".into()));
                            return;
                        };
                        finding.run.status = MethodStatus::Failed;
                        failure.kind = kind;
                        failure.message = text(&event, "message");
                        failure.input = fields(&event["input"]);
                        failure.result = event["result"].as_str().map(str::to_owned);
                        let order = event["order"].as_array().into_iter().flatten();
                        failure.order = order.filter_map(Value::as_u64).collect();
                        failure.shrunk = event["shrunk"] == true;
                        failure.reproduced = event["reproduced"] == true;
                    }
                    Some("slow") => {
                        finding.run.status = MethodStatus::Failed;
                        failure.kind = Kind::TimedOut;
                        failure.message = "no result after 10 seconds".into();
                        self.describe(index, &mut failure);
                    }
                    _ => {
                        finding.error = Some(Error::Evidence("incomplete test events".into()));
                        return;
                    }
                }
            }
            End::Died {
                case,
                kind,
                message,
                finished,
            } => {
                finding.count(&case);
                // The input that killed the program ran too.
                finding.run.inputs += u64::from(!finished);
                finding.run.status = MethodStatus::Failed;
                failure.kind = kind;
                failure.message = message;
                failure.replay = text(&case, "replay");
                // Nobody knows which input caused a crash after the last one.
                if shrink && !finished {
                    (failure.replay, failure.shrunk) =
                        self.reduce(method, index, failure.replay, kind);
                }
                self.describe(index, &mut failure);
            }
        }
        // The input that failed could depend on an earlier one. A replay
        // already runs it alone.
        if shrink {
            failure.reproduced = match self.again(index, &mut failure, finding.calls.as_ref()) {
                Ok(confirmed) => confirmed,
                Err(error @ Error::Timeout(_)) => {
                    finding.run.status = MethodStatus::TimedOut;
                    finding.error = Some(error);
                    false
                }
                Err(_) => false,
            };
            failure.shrunk &= failure.reproduced;
        }
        finding.failure = Some(failure);
    }
}

fn text(event: &Value, name: &str) -> String {
    event[name].as_str().unwrap_or_default().to_owned()
}

fn fields(value: &Value) -> Vec<(String, String)> {
    let Some(object) = value.as_object() else {
        return Vec::new();
    };
    object
        .iter()
        .filter_map(|(name, value)| Some((name.clone(), value.as_str()?.to_owned())))
        .collect()
}
