use super::Evidence;
use serde::Deserialize;
use std::collections::BTreeMap;
use verificable::testing::{Class, Edition, Kind, Method, TestReport, Tester};

#[derive(Deserialize)]
struct Report {
    version: String,
    exit_code: u8,
    status: String,
    verified: bool,
    file_verified: bool,
    #[serde(deserialize_with = "Option::deserialize")]
    scope: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    seed: Option<u64>,
    #[serde(deserialize_with = "Option::deserialize")]
    edition: Option<String>,
    targets: Vec<Target>,
    // The CLI writes an explicit null on success. A missing field could
    // conceal a build or tool failure.
    #[serde(deserialize_with = "Option::deserialize")]
    error: Option<Diagnostic>,
}

#[derive(Deserialize)]
struct Diagnostic {
    kind: String,
    stage: Option<String>,
}

#[derive(Deserialize)]
struct Target {
    name: String,
    status: String,
    property: String,
    classes: Vec<String>,
    methods: Vec<Run>,
    missing: Vec<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    failure: Option<Failure>,
}

#[derive(Deserialize)]
struct Run {
    name: String,
    status: String,
    inputs: u64,
    attempts: u64,
    exhaustive: bool,
}

#[derive(Deserialize)]
struct Failure {
    kind: String,
    method: String,
    #[serde(rename = "input")]
    _input: BTreeMap<String, String>,
    replay: String,
    reproduced: bool,
}

pub(super) fn evaluate(code: u8, stdout: &[u8], name: &str, edition: Edition) -> Option<Evidence> {
    let report: Report = super::parse(stdout)?;
    if report.version != env!("CARGO_PKG_VERSION")
        || report.exit_code != code
        || report.status != TestReport::status_for_code(code)
        || report.verified
        || report.file_verified
    {
        return None;
    }
    if report.scope.is_none() && report.targets.is_empty() && code == 2 && report.edition.is_none()
    {
        return match report.error?.kind.as_str() {
            "input" => Some(Evidence::new(
                "unsupported",
                "PBT rejected the selected input.",
            )),
            "read" | "usage" => Some(Evidence::new(
                "error",
                "PBT could not read the file or arguments.",
            )),
            _ => None,
        };
    }
    let [target] = report.targets.as_slice() else {
        return None;
    };
    if report.scope.as_deref() != Some("function") || target.name != name {
        return None;
    }
    if report.edition.as_deref() != Some(edition.as_str()) {
        return Some(Evidence::new(
            "error",
            "The PBT report did not match the requested Rust edition.",
        ));
    }
    let mut result = classify(code, target, report.error, report.seed?)?;
    result.edition = Some(edition.as_str());
    Some(result)
}

fn classify(code: u8, target: &Target, error: Option<Diagnostic>, seed: u64) -> Option<Evidence> {
    if let Some(error) = error {
        return Some(match (code, error.kind.as_str(), error.stage.as_deref()) {
            (124, "timeout", _) => Evidence::new("timeout", "The PBT run timed out."),
            (3, "tool", Some("test-build")) => {
                Evidence::new("error", "The PBT test program failed to build.")
            }
            (3, "tool" | "launch", _) => {
                Evidence::new("error", "A PBT tool failed or could not start.")
            }
            (3, "io" | "evidence" | "verification", _) => {
                Evidence::new("error", "PBT could not confirm the test evidence.")
            }
            (2, "input" | "syntax", _) => {
                Evidence::new("unsupported", "PBT rejected the selected source.")
            }
            _ => return None,
        });
    }
    if target.methods.is_empty() && target.failure.is_none() && target.missing.is_empty() {
        return Some(match (code, target.status.as_str()) {
            (2, "unsupported") => {
                Evidence::new("unsupported", "PBT does not support this function.")
            }
            (8, "proof_required") => Evidence::new(
                "incomplete",
                "The selected function needs a proof (proof_required). PBT did not run.",
            ),
            _ => return None,
        });
    }
    let pbt = target.pbt()?;
    // This command always runs fresh inputs with the default case budget.
    // A smaller sample only counts if it exhausted the domain.
    if pbt.inputs > pbt.attempts
        || (pbt.status == "passed"
            && !pbt.exhaustive
            && pbt.inputs < Tester::default().cases as u64)
    {
        return None;
    }
    let mut result = match (code, target.status.as_str(), &target.failure) {
        (6, "tested", None) if target.methods.iter().all(Run::complete) => {
            let mut passed = Evidence::new(
                "passed",
                "The selected function passed the generated inputs.",
            );
            passed.inputs = Some(pbt.inputs);
            passed
        }
        (7, "failed", Some(failure)) => failure.evaluate(target, pbt)?,
        (8, "incomplete", None) if !target.missing.is_empty() => {
            Evidence::new("incomplete", "PBT did not complete all required checks.")
        }
        _ => return None,
    };
    result.property = Some(match target.property.as_str() {
        "contracts" => "contracts",
        "panic_freedom" => "panic_freedom",
        _ => return None,
    });
    result.seed = Some(seed);
    Some(result)
}

impl Target {
    // Require exactly the methods for the reported classes. In particular,
    // a passed PBT method cannot hide a missing Miri run.
    fn pbt(&self) -> Option<&Run> {
        let mut required = Vec::new();
        for class in &self.classes {
            let class = Class::ALL.iter().find(|c| c.as_str() == class)?;
            for method in class.methods() {
                if !required.contains(&method.as_str()) {
                    required.push(method.as_str());
                }
            }
        }
        let methods = self.methods.iter().map(|run| run.name.as_str());
        let missing = self.methods.iter().filter(|run| run.status == "missing");
        if !methods.eq(required) || !missing.map(|run| &run.name).eq(&self.missing) {
            return None;
        }
        self.methods
            .iter()
            .find(|run| run.name == Method::Pbt.as_str())
    }
}

impl Run {
    fn complete(&self) -> bool {
        match self.status.as_str() {
            "passed" => self.inputs > 0,
            "not_applicable" => matches!(self.name.as_str(), "schedules" | "cancellation"),
            _ => false,
        }
    }
}

impl Failure {
    // Screen the token format without expanding runs of repeated choices.
    // Only the CLI can confirm a failure by replaying the input.
    fn recorded(&self) -> bool {
        let Some(body) = self.replay.strip_prefix("v1-") else {
            return false;
        };
        body.split('_').all(|part| {
            let digits = match part.split_once('x') {
                Some((unit, count))
                    if !unit.is_empty() && count.parse::<usize>().is_ok_and(|n| n > 1) =>
                {
                    unit
                }
                Some(_) => return false,
                None => part,
            };
            digits.len().is_multiple_of(2) && digits.bytes().all(|b| b.is_ascii_hexdigit())
        })
    }

    fn evaluate(&self, target: &Target, pbt: &Run) -> Option<Evidence> {
        if !target
            .methods
            .iter()
            .any(|m| m.name == self.method && m.status == "failed")
            || !self.recorded()
        {
            return None;
        }
        let kind = Kind::ALL.iter().find(|kind| kind.as_str() == self.kind)?;
        let mut result = match kind {
            Kind::TimedOut => Evidence::new("timeout", "One generated input timed out."),
            _ if self.method != Method::Pbt.as_str() => Evidence::new(
                "incomplete",
                "A different test method reported the failure.",
            ),
            Kind::RequiresPanicked | Kind::EnsuresPanicked => {
                Evidence::new("incomplete", "The contract panicked during evaluation.")
            }
            _ if !self.reproduced => Evidence::new(
                "incomplete",
                "PBT could not reproduce the failure in isolation.",
            ),
            Kind::EnsuresViolated if target.property != "contracts" => return None,
            Kind::EnsuresViolated | Kind::FunctionPanicked | Kind::Crashed | Kind::Deadlock
                if pbt.inputs > 0 =>
            {
                Evidence::new(
                    "caught",
                    "PBT reproduced a failing input for the selected function.",
                )
            }
            _ => return None,
        };
        result.failure_kind = Some(kind.as_str());
        result.reproduced = Some(self.reproduced);
        Some(result)
    }
}
