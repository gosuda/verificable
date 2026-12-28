//! Start the test program and read its events. A result counts only when the
//! program reports it, never because it exited with success.
use super::{Failure, Kind, Method, MethodRun, MethodStatus, harness::choices};
use crate::{Error, process::Runner};
use serde_json::Value;
use std::{
    fs,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) struct Executable<'a> {
    pub runner: &'a Runner<'a>,
    pub program: PathBuf,
    pub seed: u64,
}

/// How one start of the program ended.
enum End {
    /// The last event it reported.
    Reported(Value),
    /// It stopped without a result while running the input in this event.
    Died { case: Value, message: String },
}

/// What a method concluded about one function.
pub(super) struct Finding {
    pub run: MethodRun,
    pub failure: Option<Failure>,
    /// Set when no conclusion was possible. A failure can still be present.
    pub error: Option<Error>,
}

impl Finding {
    fn new(run: MethodRun) -> Self {
        Self {
            run,
            failure: None,
            error: None,
        }
    }
}

const LOST: &str = "the test program ended before it ran an input";

impl Executable<'_> {
    fn start(&self, index: usize, arguments: &[&str]) -> Result<End, (Error, Option<Value>)> {
        let path = self.runner.dir.join("events.jsonl");
        let clear = match fs::remove_file(&path) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
        clear.map_err(|e| (e.into(), None))?;
        let (index, seed) = (index.to_string(), self.seed.to_string());
        let mut all = vec![index.as_str(), "../events.jsonl", seed.as_str()];
        all.extend(arguments);
        let result = self.runner.run_subject("test", &self.program, &all);
        let text = fs::read_to_string(&path).unwrap_or_default();
        let mut case = None;
        let mut last = None;
        for line in text.lines() {
            // A killed program can leave an incomplete last line.
            let Ok(event) = serde_json::from_str::<Value>(line) else {
                continue;
            };
            if event["event"] == "case" {
                case = Some(event);
            } else {
                last = Some(event);
            }
        }
        let message = match result {
            Ok(()) => "exited before it finished".to_owned(),
            Err(Error::Tool {
                status, diagnostic, ..
            }) => {
                let detail = diagnostic.lines().rev().find(|l| !l.trim().is_empty());
                format!(
                    "{status}. {}",
                    detail
                        .unwrap_or_default()
                        .chars()
                        .take(300)
                        .collect::<String>()
                )
            }
            Err(error) => return Err((error, case)),
        };
        match (last, case) {
            (Some(event), _) if event["event"] == "unchecked" => Err((
                Error::Evidence("the test program was built without overflow checks or debug assertions. A Cargo setting outside the workspace turned them off".into()),
                None,
            )),
            (Some(event), _) => Ok(End::Reported(event)),
            (None, Some(case)) => Ok(End::Died { case, message }),
            (None, None) => Err((Error::Evidence(format!("{LOST} ({message})")), None)),
        }
    }

    fn input(&self, index: usize, replay: &str) -> Vec<(String, String)> {
        match self.start(index, &["show", replay]) {
            Ok(End::Reported(event)) => fields(&event["input"]),
            _ => Vec::new(),
        }
    }

    /// Each start runs simpler inputs until one kills the program again.
    fn reduce(&self, index: usize, first: String) -> (String, bool) {
        let limit = Instant::now() + Duration::from_secs(60);
        let mut replay = first;
        while Instant::now() < limit {
            let Some(choices) = choices::decode(&replay) else {
                return (replay, false);
            };
            let candidates: Vec<_> = choices::simpler(&choices)
                .iter()
                .map(|c| choices::encode(c))
                .take(500)
                .collect();
            let mut arguments = vec!["try"];
            arguments.extend(candidates.iter().map(String::as_str));
            match self.start(index, &arguments) {
                Ok(End::Died { case, .. }) if case["replay"] != replay.as_str() => {
                    replay = text(&case, "replay");
                }
                Ok(End::Reported(_)) => return (replay, true),
                _ => return (replay, false),
            }
        }
        (replay, false)
    }

    pub fn explore(&self, index: usize, cases: usize) -> Finding {
        let mut finding = Finding::new(MethodRun::new(Method::Pbt));
        self.conclude(
            index,
            &["explore", &cases.to_string(), "65536"],
            &mut finding,
        );
        let run = &mut finding.run;
        if run.status == MethodStatus::Passed && !run.exhaustive && run.inputs < cases as u64 {
            run.status = MethodStatus::Missing;
            run.reason = Some(format!(
                "only {} of {cases} required inputs ran. requires rejected {} others",
                run.inputs, run.filtered
            ));
        } else if run.status == MethodStatus::Passed && run.inputs == 0 {
            run.status = MethodStatus::Missing;
            run.reason = Some(format!(
                "requires rejected all {} possible inputs",
                run.filtered
            ));
        }
        finding
    }

    /// Run one recorded input. Passing it says nothing about other inputs.
    pub fn replay(&self, index: usize, token: &str) -> Finding {
        let mut finding = Finding::new(MethodRun::new(Method::Pbt));
        self.conclude(index, &["replay", token], &mut finding);
        if finding.run.status == MethodStatus::Passed {
            finding.run.status = MethodStatus::Missing;
            finding.run.reason = Some(match finding.run.inputs {
                0 => "requires now rejects the replayed input".into(),
                _ => "the replayed input passes. Run without --replay to test the function".into(),
            });
        }
        finding
    }

    fn conclude(&self, index: usize, arguments: &[&str], finding: &mut Finding) {
        let count = |run: &mut MethodRun, event: &Value| {
            run.inputs = event["inputs"].as_u64().unwrap_or_default();
            run.filtered = event["filtered"].as_u64().unwrap_or_default();
        };
        let end = match self.start(index, arguments) {
            Ok(end) => end,
            Err((error, case)) => {
                finding.run.status = match error {
                    Error::Timeout(_) => MethodStatus::TimedOut,
                    _ => MethodStatus::Missing,
                };
                finding.run.reason = Some(match case {
                    Some(case) => {
                        count(&mut finding.run, &case);
                        format!("stopped while running input {}", text(&case, "replay"))
                    }
                    None => "stopped before it ran an input".into(),
                });
                finding.error = Some(error);
                return;
            }
        };
        let (kind, message, replay) = match end {
            End::Reported(event) => {
                count(&mut finding.run, &event);
                finding.run.exhaustive = event["exhaustive"] == true;
                match event["event"].as_str() {
                    Some("done") => {
                        finding.run.status = MethodStatus::Passed;
                        return;
                    }
                    Some("fail") => {
                        finding.run.status = MethodStatus::Failed;
                        let Some(kind) = event["kind"].as_str().and_then(Kind::parse) else {
                            finding.error = Some(Error::Evidence("unknown test failure".into()));
                            return;
                        };
                        finding.failure = Some(Failure {
                            kind,
                            method: finding.run.method,
                            message: text(&event, "message"),
                            input: fields(&event["input"]),
                            result: event["result"].as_str().map(str::to_owned),
                            replay: text(&event, "replay"),
                            shrunk: event["shrunk"] == true,
                            reproduced: event["reproduced"] == true,
                        });
                        return;
                    }
                    Some("slow") => {
                        let replay = text(&event, "replay");
                        finding.run.status = MethodStatus::TimedOut;
                        finding.run.reason = Some("one input ran for more than 10 seconds".into());
                        finding.failure = Some(Failure {
                            kind: Kind::TimedOut,
                            method: finding.run.method,
                            message: "no result after 10 seconds".into(),
                            input: self.input(index, &replay),
                            result: None,
                            replay,
                            shrunk: false,
                            reproduced: true,
                        });
                        return;
                    }
                    _ => {
                        finding.error = Some(Error::Evidence("incomplete test events".into()));
                        return;
                    }
                }
            }
            End::Died { case, message } => {
                count(&mut finding.run, &case);
                // The input that killed the program ran too.
                finding.run.inputs += 1;
                (Kind::Crashed, message, text(&case, "replay"))
            }
        };
        let (replay, shrunk) = match arguments[0] {
            "explore" => self.reduce(index, replay),
            _ => (replay, false),
        };
        finding.run.status = MethodStatus::Failed;
        finding.failure = Some(Failure {
            kind,
            method: finding.run.method,
            message,
            input: self.input(index, &replay),
            result: None,
            replay,
            shrunk,
            reproduced: true,
        });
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
