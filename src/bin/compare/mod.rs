//! Compare declarations offline. Optionally recheck baseline contracts or
//! exercise both trusted versions on shared inputs. Neither approves a change.
mod source;

use super::{function_name, output, set_proof_edition};
use serde_json::{Value, json};
use source::Source;
use std::{ffi::OsString, fs, time::Duration};
use verificable::{
    Error, Scan, Scope, Verifier,
    testing::{Edition, Tester, behavior},
};

const USAGE: &str = "usage: cargo verificable compare --baseline BASE.rs [--json] [--recheck [--edition 2021|2024]] [--function NAME] [--] CURRENT.rs\n       cargo verificable compare --baseline BASE.rs --behavior [--json] [--function NAME] [--cases N] [--seed N] [--edition 2018|2021|2024] [--replay TOKEN] [--timeout SECONDS] [--] CURRENT.rs";

struct Args {
    baseline: OsString,
    current: OsString,
    function: Option<String>,
    recheck: Option<Edition>,
    behavior: Option<Tester>,
}

// Replay the exact spelling of generated method names, raw identifiers
// and concrete calls. The testing library validates type arguments.
fn behavior_name(arg: Option<OsString>) -> Option<String> {
    let name = arg?.into_string().ok()?;
    (name.contains('<')
        || name
            .split("::")
            .all(|s| syn::parse_str::<syn::Ident>(s).is_ok()))
    .then_some(name)
}

fn parse(args: Vec<OsString>) -> Result<Args, &'static str> {
    let requested = args
        .iter()
        .take_while(|s| *s != "--")
        .any(|s| s == "--behavior");
    let mut tester = Tester::default();
    let mut behavior = false;
    let (mut cases, mut seed, mut timeout) = (false, false, false);
    let number = |arg: Option<OsString>| {
        arg.and_then(|arg| arg.to_str()?.parse::<u64>().ok())
            .ok_or(USAGE)
    };
    let mut args = args.into_iter();
    let (mut baseline, mut current, mut function) = (None, None, None);
    let (mut json, mut recheck) = (false, false);
    let mut edition = None;
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--baseline") if baseline.is_none() => {
                let path = args.next().ok_or(USAGE)?;
                if path.as_encoded_bytes().starts_with(b"-") {
                    return Err(USAGE);
                }
                baseline = Some(path);
            }
            Some("--function") if function.is_none() => {
                let name = if requested {
                    behavior_name
                } else {
                    function_name
                };
                function = Some(name(args.next()).ok_or(USAGE)?)
            }
            Some("--json") if !json => json = true,
            Some("--recheck") if !recheck => recheck = true,
            Some("--behavior") if !behavior => behavior = true,
            Some("--edition") if requested => {
                if edition.is_some() {
                    return Err("Specify --edition only once.");
                }
                edition = Some(
                    args.next()
                        .and_then(|s| Edition::named(s.to_str()?))
                        .ok_or("--behavior --edition requires 2018, 2021 or 2024.")?,
                );
            }
            Some("--cases") if requested && !cases => {
                cases = true;
                let count = number(args.next())?;
                if !(1..=10_000_000).contains(&count) {
                    return Err(USAGE);
                }
                tester.cases = count as usize;
            }
            Some("--seed") if requested && !seed => {
                seed = true;
                tester.seed = number(args.next())?;
            }
            Some("--timeout") if requested && !timeout => {
                timeout = true;
                let seconds = number(args.next())?;
                if seconds == 0 {
                    return Err(USAGE);
                }
                tester.verifier.timeout = Duration::from_secs(seconds);
            }
            Some("--replay") if requested && tester.replay.is_none() => {
                tester.replay = Some(
                    args.next()
                        .and_then(|s| s.into_string().ok())
                        .ok_or(USAGE)?,
                );
            }
            Some("--edition") => set_proof_edition(&mut edition, args.next())?,
            Some("--") if current.is_none() && args.len() == 1 => {
                current = args.next();
                break;
            }
            _ if current.is_none() && !arg.as_encoded_bytes().starts_with(b"-") => {
                current = Some(arg)
            }
            _ => return Err(USAGE),
        }
    }
    if requested != behavior || behavior && recheck {
        return Err("Choose --behavior or --recheck separately.");
    }
    if edition.is_some() && !recheck && !behavior {
        return Err("compare --edition requires --recheck or --behavior.");
    }
    tester.edition = edition.unwrap_or_default();
    Ok(Args {
        baseline: baseline.ok_or(USAGE)?,
        current: current.ok_or(USAGE)?,
        function,
        recheck: recheck.then_some(tester.edition),
        behavior: behavior.then_some(tester),
    })
}

fn status(code: u8) -> &'static str {
    match code {
        0 => "unchanged",
        1 => "open_goals",
        2 => "input_error",
        5 => "review_required",
        6 => "tested",
        8 => "incomplete",
        124 => "timeout",
        _ => "tool_error",
    }
}

struct Comparison {
    function: Option<String>,
    baseline_scope: Option<Scope>,
    current_scope: Option<Scope>,
    changes: Vec<Value>,
    recheck: &'static str,
    edition: Option<Edition>,
    theorems: Vec<Value>,
    behavior: Option<(behavior::Report, OsString, OsString)>,
}

fn validate(side: &str, scan: &Scan) -> Result<(), (u8, String)> {
    if !scan.blockers.is_empty() {
        return Err((2, format!("{side}: {}", scan.blockers.join("; "))));
    }
    if scan.targets.is_empty() {
        return Err((2, format!("{side}: no supported targets")));
    }
    Ok(())
}

impl Comparison {
    fn evaluate(&mut self, args: Args) -> Result<(), (u8, String)> {
        self.function = args.function;
        self.edition = args.recheck;
        let selector = self.function.as_deref();
        let baseline = fs::read_to_string(&args.baseline)
            .map_err(|_| (2, "cannot read baseline as UTF-8".into()))?;
        let previous =
            verificable::scan(&baseline, selector).map_err(|e| (2, format!("baseline: {e}")))?;
        self.baseline_scope = Some(previous.scope);
        if args.behavior.is_none() {
            validate("baseline", &previous)?;
        }
        let current = fs::read_to_string(&args.current)
            .map_err(|_| (2, "cannot read current source as UTF-8".into()))?;
        let next =
            verificable::scan(&current, selector).map_err(|e| (2, format!("current: {e}")))?;
        self.current_scope = Some(next.scope);
        // Eligibility for testing is independent of eligibility for proof.
        // Only this explicit mode can execute either file.
        if let Some(tester) = args.behavior {
            let report = tester
                .compare_behavior(&baseline, &current, selector)
                .map_err(|e| (output::Failure::Verify(&e).code(), e.to_string()))?;
            self.behavior = Some((report, args.baseline, args.current));
        }
        let targets = self.behavior.as_ref().map(|(r, _, _)| r.targets.as_slice());
        let old = Source::including(&baseline, &previous, targets.map(|t| (t, true)))
            .map_err(|e| (2, format!("baseline: {e}")))?;
        let new = Source::including(&current, &next, targets.map(|t| (t, false)))
            .map_err(|e| (2, format!("current: {e}")))?;
        // Preserve evidence of removed targets even if selection is now empty.
        self.changes = old.changes(&new);
        if let Some((report, _, _)) = &self.behavior {
            for target in &report.targets {
                if let Some(diff) = &target.requires_difference {
                    self.changes.push(json!({
                        "target": target.name, "kind": "requires_acceptance",
                        "before": diff.old, "after": diff.new, "input": diff.input,
                    }));
                }
            }
            let result = match report.status() {
                behavior::Status::Timeout => (124, "behavior comparison timed out"),
                behavior::Status::ToolError => (3, "behavior comparison could not finish"),
                behavior::Status::Changed => {
                    (5, "independent review required for changed behavior")
                }
                _ if report.requires_changed() => (
                    5,
                    "independent review required for changed precondition acceptance",
                ),
                _ if !self.changes.is_empty() => (
                    5,
                    "independent review required for changed declarations or coverage",
                ),
                behavior::Status::Tested => (6, "tested (exit code 6)"),
                _ => (8, "behavior comparison incomplete (exit code 8)"),
            };
            return Err((result.0, result.1.into()));
        }
        validate("current", &next)?;
        if let Some(edition) = self.edition {
            let Some(source) = old.with_bodies(&new, selector).map_err(|e| (2, e))? else {
                return Err((
                    5,
                    "recheck unavailable: targets, signatures, types or coverage differ".into(),
                ));
            };
            let checked = Verifier::default()
                .verify_selected_in_edition(&source, selector, edition)
                .map_err(|e| {
                    let code = output::Failure::Verify(&e).code();
                    self.recheck = status(code);
                    // A child's output may contain private paths or arbitrary text.
                    let detail = match e {
                        Error::Launch { stage, .. } => format!("cannot launch {stage}"),
                        Error::Tool { stage, .. } => format!("{stage} failed"),
                        Error::Timeout(stage) => format!("timed out during {stage}"),
                        Error::Evidence(_) => "proof evidence unavailable".into(),
                        _ => self.recheck.into(),
                    };
                    (code, format!("baseline contract recheck: {detail}"))
                })?;
            self.recheck = "verified";
            for (t, theorem) in checked.scan.targets.iter().zip(&checked.theorems) {
                self.theorems.push(json!({
                    "target": t.name, "name": theorem.name, "mode": t.mode.to_string(),
                    "goals": theorem.conditions, "closed_by": output::closer(theorem),
                    "axioms": theorem.axioms,
                    "correspondence": output::correspondence(t),
                }));
            }
        }
        if !self.changes.is_empty() {
            return Err((
                5,
                "independent review required for changed declarations or coverage".into(),
            ));
        }
        Ok(())
    }

    fn print(&self, json: bool, code: u8, message: Option<&str>) {
        let review = !self.changes.is_empty()
            || matches!(code, 2 | 5)
            || self.behavior.as_ref().is_some_and(|(r, _, _)| r.changed());
        let baseline = self.baseline_scope.map(|s| s.to_string());
        let current = self.current_scope.map(|s| s.to_string());
        if json {
            let mut value = json!({
                "version": env!("CARGO_PKG_VERSION"), "function": self.function,
                "status": status(code), "exit_code": code, "review_required": review,
                "baseline_scope": baseline, "current_scope": current,
                "changes": self.changes, "implication": "unknown", "message": message,
                "recheck": {
                    "status": self.recheck, "edition": self.edition.map(Edition::as_str),
                    "replayed": self.theorems.len(), "theorems": self.theorems,
                },
            });
            if let Some((report, _, _)) = &self.behavior {
                value["behavior"] = report.json();
                if let Some(error) = &report.error {
                    value["behavior"]["error"] = output::diagnostic(error);
                }
            }
            verificable::incremental::annotate(&mut value);
            println!("{value}");
            return;
        }
        println!(
            "status={} review_required={review} implication=unknown",
            status(code)
        );
        if let (Some(before), Some(after)) = (baseline, current) {
            println!("scope: {before} -> {after}");
        }
        if let Some(name) = &self.function {
            println!("selected: {name}");
        }
        for change in &self.changes {
            let target = change["target"].as_str().unwrap_or("file");
            let kind = change["kind"].as_str().unwrap_or("change");
            println!(
                "{target} {kind}: {} -> {}",
                change["before"], change["after"]
            );
        }
        println!(
            "baseline recheck={} replayed={}",
            self.recheck,
            self.theorems.len()
        );
        if let Some((report, old, new)) = &self.behavior {
            print!(
                "{}",
                report.text(&old.to_string_lossy(), &new.to_string_lossy())
            );
            if let Some(error) = &report.error {
                eprintln!("verificable: {error}");
            }
        }
        for theorem in &self.theorems {
            println!(
                "{} {} closed_by={}",
                theorem["target"], theorem["name"], theorem["closed_by"]
            );
        }
    }
}

pub(super) fn run(args: Vec<OsString>) -> Result<(), (u8, String)> {
    // An earlier usage error must not swallow --json. Paths after -- are literal.
    let mut flags = args.iter().take_while(|s| *s != "--");
    let json = flags.clone().any(|arg| arg == "--json");
    let recheck = flags.any(|arg| arg == "--recheck");
    let mut comparison = Comparison {
        function: None,
        baseline_scope: None,
        current_scope: None,
        changes: Vec::new(),
        recheck: if recheck {
            "unavailable"
        } else {
            "not_requested"
        },
        edition: None,
        theorems: Vec::new(),
        behavior: None,
    };
    let result = parse(args)
        .map_err(|message| (2, message.to_owned()))
        .and_then(|args| comparison.evaluate(args));
    match &result {
        Ok(()) => comparison.print(json, 0, None),
        Err((code, message)) => comparison.print(json, *code, Some(message)),
    }
    result
}
