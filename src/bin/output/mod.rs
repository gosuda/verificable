//! Verification output is separate from the scan protocol. Only a Report,
//! which the library returns after audit and replay, can supply theorems.
pub(super) mod claims;
pub(crate) mod goals;
use serde_json::{Value, json};
use verificable::{CallGraph, Error, Scope, SelectionReport, Theorem, testing::Edition};

pub(super) fn closer(theorem: &Theorem) -> &'static str {
    if theorem.used_vrml() {
        "vrml"
    } else {
        "hax_mvcgen"
    }
}

#[derive(Clone, Copy)]
pub(super) enum Failure<'a> {
    Usage(&'static str),
    Read,
    Verify(&'a Error),
    Partial,
}

impl Failure<'_> {
    pub(super) fn code(self) -> u8 {
        match self {
            Self::Verify(Error::OpenGoals { .. }) => 1,
            Self::Usage(_) | Self::Read | Self::Verify(Error::Input(_) | Error::Syntax(_)) => 2,
            Self::Partial => 4,
            Self::Verify(Error::Timeout(_)) => 124,
            Self::Verify(_) => 3,
        }
    }

    // OS errors and tool diagnostics can contain private paths, source or
    // arbitrary child output. Keep machine diagnostics independent of them.
    fn details(self) -> (&'static str, Option<&'static str>, &'static str) {
        match self {
            Self::Usage(message) => ("usage", None, message),
            Self::Read => ("read", None, "Could not read the Rust input as UTF-8."),
            Self::Partial => ("partial", None, "Only the selected targets were verified."),
            Self::Verify(error) => match error {
                Error::Syntax(_) => ("syntax", None, "Invalid Rust or contract syntax."),
                Error::Input(_) => ("input", None, "Unsupported input or assumptions."),
                Error::Io(_) => ("io", None, "Verification I/O failed."),
                Error::Launch { stage, .. } => {
                    ("launch", Some(stage), "Cannot start a verification tool.")
                }
                Error::Tool { stage, .. } => ("tool", Some(stage), "A verification tool failed."),
                Error::Evidence(_) => (
                    "evidence",
                    None,
                    "The required evidence could not be confirmed.",
                ),
                Error::OpenGoals { .. } => (
                    "open_goals",
                    Some("prove"),
                    "Proof search left a goal open.",
                ),
                Error::Timeout(stage) => ("timeout", Some(stage), "Verification timed out."),
                _ => ("verification", None, "Verification failed."),
            },
        }
    }
}

/// The machine diagnostic for a failed stage, without its private output.
pub(super) fn diagnostic(error: &Error) -> Value {
    let (kind, stage, message) = Failure::Verify(error).details();
    json!({"kind": kind, "stage": stage, "message": message})
}

// Use the scalar inventory from the library, but never the scan's status.
fn base(strict: bool, scan: Option<&CallGraph>, edition: Option<Edition>) -> Value {
    let mut value = scan.map(CallGraph::json).unwrap_or_else(|| {
        json!({
            "scope": null, "targets": [], "excluded": [], "blockers": [], "excludes_debug": false,
        })
    });
    value["version"] = json!(env!("CARGO_PKG_VERSION"));
    value["edition"] = json!(edition.map(Edition::as_str));
    value["strict"] = json!(strict);
    value["verified"] = json!(false);
    value["file_verified"] = json!(false);
    value["theorems"] = json!([]);
    value["rungs"] = json!([]);
    value["replayed"] = json!(0);
    value
}

pub(super) fn reject(
    strict: bool,
    scan: Option<&CallGraph>,
    failure: Failure<'_>,
    edition: Option<Edition>,
) -> (u8, String) {
    let mut value = base(strict, scan, edition);
    if let Failure::Verify(error @ Error::OpenGoals { .. }) = failure {
        value["open_goals"] = json!(open_goals(scan, error));
    }
    write_error(value, failure)
}

pub(super) fn open_goals(graph: Option<&CallGraph>, error: &Error) -> goals::OpenGoals {
    graph
        .and_then(|g| goals::identify(g, error.open_obligations(), 0, |t| Some(t.name.clone())))
        .unwrap_or_else(goals::OpenGoals::unknown)
}

fn write_error(mut value: Value, failure: Failure<'_>) -> (u8, String) {
    let code = failure.code();
    let (kind, stage, message) = failure.details();
    value["status"] = json!(match code {
        1 => "open_goals",
        2 => "input_error",
        4 => "partial",
        124 => "timeout",
        _ => "tool_error",
    });
    value["exit_code"] = json!(code);
    value["error"] = json!({"kind": kind, "stage": stage, "message": message});
    verificable::incremental::annotate(&mut value);
    println!("{value}");
    (code, message.into())
}

// Called only for theorems in a report that has passed all three kernel
// replays. Keep the original public Report and Theorem layouts intact.
pub(super) fn correspondence(target: &verificable::Selected) -> Value {
    let name = &target.extracted;
    let source = format!("Verificable.Source.{name}");
    json!({
        "body": format!("{source}.body_eq"),
        "pre": target.requires.then(|| format!("{source}.pre_eq")),
        "post": format!("{source}.post_eq"),
        "spec": format!("subject.{name}.spec.correspondence"),
        "layout": target.method.as_ref().map(|_| format!("Verificable.Source.layout_{name}")),
    })
}

pub(super) fn verified(
    strict: bool,
    selection: &SelectionReport,
    graph: &CallGraph,
    edition: Edition,
    inspection: Option<&verificable::inspect::Inspection>,
) -> Result<(), (u8, String)> {
    let SelectionReport { report, scan } = selection;
    let mut value = base(strict, Some(graph), Some(edition));
    let mut theorems = Vec::new();
    let assumed = value["targets"].as_array().into_iter().flatten();
    for ((target, theorem), assumed) in scan.targets.iter().zip(&report.theorems).zip(assumed) {
        theorems.push(json!({
            "target": target.name,
            "name": theorem.name,
            "mode": report.mode.to_string(),
            "precondition": assumed["precondition"],
            "goals": theorem.conditions,
            "closed_by": closer(theorem),
            "axioms": theorem.axioms,
            "correspondence": correspondence(target),
        }));
    }
    for site in value
        .get_mut("calls")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
    {
        if let Some(caller) = site["caller"].as_str().map(str::to_owned) {
            site["mapping"] = if site["forwarding"].is_array() {
                json!("auditDirect")
            } else {
                json!(format!("Verificable.Source.{caller}.calls_eq"))
            };
            if site["requires"] == true {
                site["domain"] = json!(format!("subject.{caller}.calls.proof"));
            }
        }
    }
    if let Some(listing) = inspection {
        value["inspection"] = json!(listing);
    }
    value["theorems"] = Value::Array(theorems);
    value["replayed"] = json!(report.theorems.len());
    value["rungs"] = json!(report.rungs);
    // The selected proofs are genuine, but automatic coverage was incomplete.
    if scan.scope == Scope::Partial {
        return Err(write_error(value, Failure::Partial));
    }
    value["verified"] = json!(true);
    value["file_verified"] = json!(scan.scope == Scope::File);
    value["status"] = json!("verified");
    value["exit_code"] = json!(0);
    value["error"] = Value::Null;
    verificable::incremental::annotate(&mut value);
    println!("{value}");
    Ok(())
}
