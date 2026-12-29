//! Compare source declarations offline, optionally proving the previous
//! contracts against the current bodies. Neither operation approves a change.
mod source;

use super::{function_name, output};
use serde_json::{Value, json};
use source::Source;
use std::{ffi::OsString, fs};
use verificable::{Error, Scan, Scope};

const USAGE: &str = "usage: cargo verificable compare --baseline BASE.rs [--json] [--recheck] [--function NAME] [--] CURRENT.rs";

struct Args {
    baseline: OsString,
    current: OsString,
    function: Option<String>,
}

fn parse(args: Vec<OsString>) -> Option<Args> {
    let mut args = args.into_iter();
    let (mut baseline, mut current, mut function) = (None, None, None);
    let (mut json, mut recheck) = (false, false);
    while let Some(arg) = args.next() {
        match arg.to_str() {
            Some("--baseline") if baseline.is_none() => {
                let path = args.next()?;
                if path.as_encoded_bytes().starts_with(b"-") {
                    return None;
                }
                baseline = Some(path);
            }
            Some("--function") if function.is_none() => {
                function = Some(function_name(args.next())?)
            }
            Some("--json") if !json => json = true,
            Some("--recheck") if !recheck => recheck = true,
            Some("--") if current.is_none() && args.len() == 1 => {
                current = args.next();
                break;
            }
            _ if current.is_none() && !arg.as_encoded_bytes().starts_with(b"-") => {
                current = Some(arg)
            }
            _ => return None,
        }
    }
    Some(Args {
        baseline: baseline?,
        current: current?,
        function,
    })
}

fn status(code: u8) -> &'static str {
    match code {
        0 => "unchanged",
        1 => "open_goals",
        2 => "input_error",
        5 => "review_required",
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
    theorems: Vec<Value>,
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
    fn evaluate(&mut self, args: Args, recheck: bool) -> Result<(), (u8, String)> {
        self.function = args.function;
        let selector = self.function.as_deref();
        let baseline = fs::read_to_string(args.baseline)
            .map_err(|_| (2, "cannot read baseline as UTF-8".into()))?;
        let previous =
            verificable::scan(&baseline, selector).map_err(|e| (2, format!("baseline: {e}")))?;
        self.baseline_scope = Some(previous.scope);
        validate("baseline", &previous)?;
        let old = Source::new(&baseline, &previous).map_err(|e| (2, format!("baseline: {e}")))?;
        let current = fs::read_to_string(args.current)
            .map_err(|_| (2, "cannot read current source as UTF-8".into()))?;
        let next =
            verificable::scan(&current, selector).map_err(|e| (2, format!("current: {e}")))?;
        self.current_scope = Some(next.scope);
        let new = Source::new(&current, &next).map_err(|e| (2, format!("current: {e}")))?;
        // Preserve evidence of removed targets even if selection is now empty.
        self.changes = old.changes(&new);
        validate("current", &next)?;
        if recheck {
            let Some(source) = old.with_bodies(&new, selector).map_err(|e| (2, e))? else {
                return Err((
                    5,
                    "recheck unavailable: targets, signatures, types or coverage differ".into(),
                ));
            };
            let checked = verificable::verify_selected(&source, selector).map_err(|e| {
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
        let review = !self.changes.is_empty() || matches!(code, 2 | 5);
        let baseline = self.baseline_scope.map(|s| s.to_string());
        let current = self.current_scope.map(|s| s.to_string());
        if json {
            println!(
                "{}",
                json!({
                    "version": env!("CARGO_PKG_VERSION"), "function": self.function,
                    "status": status(code), "exit_code": code, "review_required": review,
                    "baseline_scope": baseline, "current_scope": current,
                    "changes": self.changes, "implication": "unknown", "message": message,
                    "recheck": {"status": self.recheck, "replayed": self.theorems.len(), "theorems": self.theorems},
                })
            );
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
        theorems: Vec::new(),
    };
    let result = parse(args)
        .ok_or_else(|| (2, USAGE.to_owned()))
        .and_then(|args| comparison.evaluate(args, recheck));
    match &result {
        Ok(()) => comparison.print(json, 0, None),
        Err((code, message)) => comparison.print(json, *code, Some(message)),
    }
    result
}
