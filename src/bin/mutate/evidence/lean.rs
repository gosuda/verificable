use super::Evidence;
use serde::{Deserialize, de::IgnoredAny};
use std::fmt::Write;
use verificable::testing::Edition;

#[derive(Deserialize)]
struct Comparison {
    version: String,
    exit_code: u8,
    status: String,
    function: String,
    #[serde(deserialize_with = "Option::deserialize")]
    baseline_scope: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    current_scope: Option<String>,
    review_required: bool,
    changes: Vec<IgnoredAny>,
    #[serde(deserialize_with = "Option::deserialize")]
    message: Option<String>,
    recheck: Recheck,
}

#[derive(Deserialize)]
struct Recheck {
    edition: String,
    status: String,
    replayed: usize,
    theorems: Vec<Theorem>,
}

#[derive(Deserialize)]
struct Theorem {
    target: String,
    name: String,
    mode: String,
    goals: usize,
    closed_by: String,
    axioms: Vec<String>,
    correspondence: Correspondence,
}

#[derive(Deserialize)]
struct Correspondence {
    body: String,
    post: String,
    spec: String,
    #[serde(deserialize_with = "Option::deserialize")]
    pre: Option<String>,
    #[serde(deserialize_with = "Option::deserialize")]
    layout: Option<String>,
}

pub(super) fn evaluate(code: u8, stdout: &[u8], name: &str, edition: Edition) -> Option<Evidence> {
    let report: Comparison = super::parse(stdout)?;
    let check = report.recheck;
    if report.version != env!("CARGO_PKG_VERSION")
        || report.exit_code != code
        || report.function != name
        || report.review_required != (!report.changes.is_empty() || matches!(code, 2 | 5))
        || report.message.is_some() != (code != 0)
        || check.edition != edition.as_str()
        || check.replayed != check.theorems.len()
    {
        return None;
    }
    // An unsupported input can stop the comparison before either scan.
    if code == 2
        && report.status == "input_error"
        && matches!(check.status.as_str(), "unavailable" | "input_error")
        && check.replayed == 0
    {
        let mut result = match report.message.as_deref() {
            Some("cannot read baseline as UTF-8" | "cannot read current source as UTF-8") => {
                Evidence::new("error", "The comparison could not read a source file.")
            }
            _ => Evidence::new("unsupported", "Lean could not recheck the selected source."),
        };
        result.review_required = Some(report.review_required);
        return Some(result);
    }
    if report.baseline_scope.as_deref() != Some("function")
        || report.current_scope.as_deref() != Some("function")
    {
        return None;
    }
    let property = match (check.status.as_str(), check.theorems.as_slice()) {
        ("verified", [theorem]) => Some(theorem.validate(name)?),
        ("verified", _) => return None,
        (_, []) => None,
        _ => return None,
    };
    let mut result = match (code, report.status.as_str(), check.status.as_str()) {
        (0, "unchanged", "verified") if !report.review_required => Evidence::new(
            "passed",
            "Lean replayed the selected baseline theorem on the current body.",
        ),
        (1, "open_goals", "open_goals") => Evidence::new(
            "unproven",
            "Lean left open goals. No counterexample was established.",
        ),
        (5, "review_required", "unavailable" | "verified") => Evidence::new(
            "incomplete",
            "The baseline comparison requires independent review.",
        ),
        (3, "tool_error", "tool_error") => match report.message.as_deref() {
            Some(
                "baseline contract recheck: build failed"
                | "baseline contract recheck: check failed",
            ) => Evidence::new("error", "The Lean recheck failed to build."),
            _ => Evidence::new(
                "error",
                "A Lean tool failed or proof evidence was unavailable.",
            ),
        },
        (124, "timeout", "timeout") => Evidence::new("timeout", "The Lean recheck timed out."),
        _ => return None,
    };
    result.property = property;
    result.edition = Some(edition.as_str());
    result.replayed = Some(check.replayed);
    result.review_required = Some(report.review_required);
    Some(result)
}

impl Theorem {
    fn validate(&self, name: &str) -> Option<&'static str> {
        let extracted = self
            .name
            .strip_prefix("subject.")?
            .strip_suffix(".spec.proof")?;
        let closer = if self.goals == 0 {
            "hax_mvcgen"
        } else {
            "vrml"
        };
        if self.target != name
            || self.closed_by != closer
            || !self.axioms.iter().enumerate().all(|(i, axiom)| {
                matches!(
                    axiom.as_str(),
                    "propext" | "Classical.choice" | "Quot.sound"
                ) && !self.axioms[..i].contains(axiom)
            })
        {
            return None;
        }
        let related = &self.correspondence;
        let source = format!("Verificable.Source.{extracted}");
        if related.body != format!("{source}.body_eq")
            || related.post != format!("{source}.post_eq")
            || related.spec != format!("subject.{extracted}.spec.correspondence")
            || related
                .pre
                .as_ref()
                .is_some_and(|pre| *pre != format!("{source}.pre_eq"))
        {
            return None;
        }
        if let Some((owner, method)) = name.split_once("::") {
            // The source scanner hex-encodes the owner and adds underscores
            // when a free function already occupies the wrapper name.
            let mut wrapper = String::from("verificable_method_");
            for byte in owner.bytes() {
                write!(wrapper, "{byte:02x}").ok()?;
            }
            write!(wrapper, "_{method}").ok()?;
            if !extracted.strip_prefix(&wrapper)?.bytes().all(|b| b == b'_')
                || *related.layout.as_ref()? != format!("Verificable.Source.layout_{extracted}")
            {
                return None;
            }
        } else if extracted != name || related.layout.is_some() {
            return None;
        }
        match self.mode.as_str() {
            "contracts" => Some("contracts"),
            "panic-freedom" if related.pre.is_none() => Some("panic-freedom"),
            _ => None,
        }
    }
}
