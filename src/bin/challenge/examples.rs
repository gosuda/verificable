//! Read the oracle once. An implementation result can disagree with a
//! reviewed expectation, but can never supply one.
use super::{
    Check, Problem,
    query::{Scalar, Search},
    source::Subject,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::HashSet;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Reviewed {
    parameters: Vec<String>,
    allowed: Vec<Allowed>,
    rejected: Vec<Vec<Scalar>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Allowed {
    inputs: Vec<Scalar>,
    expected: Scalar,
    #[serde(default)]
    forbidden: Vec<Scalar>,
}

#[derive(Serialize)]
pub(super) struct Example {
    inputs: Vec<Scalar>,
    allowed: bool,
    expected: Option<Scalar>,
    admitted: bool,
    expected_accepted: Option<bool>,
    actual: Option<Scalar>,
    actual_accepted: Option<bool>,
    forbidden: Vec<Outcome>,
    pub findings: Vec<&'static str>,
}

#[derive(Serialize)]
struct Outcome {
    result: Scalar,
    accepted: Option<bool>,
}

impl Subject<'_> {
    pub fn admits(&self, search: &Search, inputs: &[Scalar]) -> Check<bool> {
        if self.requires.is_none() {
            return Ok(true);
        }
        search.truth(self.pre(), &self.inputs, inputs)
    }

    pub fn accepts(&self, search: &Search, inputs: &[Scalar], result: Scalar) -> Check<bool> {
        let mut values = inputs.to_vec();
        values.push(result);
        search.truth(self.post(), &self.variables(), &values)
    }

    pub fn observe(&self, search: &Search, data: &str) -> Check<Vec<Example>> {
        let review: Reviewed = serde_json::from_str(data).map_err(|_| {
            Problem::input(
                "Expected JSON with parameters, allowed and rejected. See challenge --help.",
            )
        })?;
        if !review
            .parameters
            .iter()
            .eq(self.inputs.iter().map(|p| &p.name))
        {
            return Err(Problem::input(
                "Example parameters must match the argument names in declaration order.",
            ));
        }
        let count = review.allowed.len() + review.rejected.len();
        let outcomes = review
            .allowed
            .iter()
            .map(|a| a.forbidden.len())
            .sum::<usize>();
        if count > 256 || outcomes > 512 {
            return Err(Problem::input(
                "At most 256 reviewed inputs and 512 forbidden results are supported.",
            ));
        }
        let mut seen = HashSet::new();
        for values in review
            .allowed
            .iter()
            .map(|a| &a.inputs)
            .chain(&review.rejected)
        {
            if values.len() != self.inputs.len()
                || !values.iter().zip(&self.inputs).all(|(&v, p)| p.accepts(v))
            {
                return Err(Problem::input(
                    "An example does not match the input arity, types or ranges.",
                ));
            }
            if !seen.insert(values) {
                return Err(Problem::input(
                    "An input may occur only once across allowed and rejected examples.",
                ));
            }
        }
        for allowed in &review.allowed {
            let mut outcomes = HashSet::new();
            for &result in std::iter::once(&allowed.expected).chain(&allowed.forbidden) {
                if !self.result.accepts(result) || !outcomes.insert(result) {
                    return Err(Problem::input(
                        "Expected and forbidden results must be distinct and match the return type.",
                    ));
                }
            }
        }
        let mut examples = Vec::new();
        for case in review.allowed {
            search.remaining()?;
            let inputs = case.inputs;
            let admitted = self.admits(search, &inputs)?;
            let mut findings = Vec::new();
            let mut actual = None;
            let mut actual_accepted = None;
            let mut expected_accepted = None;
            if admitted {
                let expected = self.accepts(search, &inputs, case.expected)?;
                expected_accepted = Some(expected);
                if !expected {
                    findings.push("expected_result_rejected");
                }
                match search.result(self.body, &self.inputs, &inputs, &self.result) {
                    Ok(result) => {
                        actual = Some(result);
                        let accepted = self.accepts(search, &inputs, result)?;
                        actual_accepted = Some(accepted);
                        if result != case.expected {
                            findings.push("wrong_result");
                        }
                        if !accepted {
                            findings.push("postcondition_violated");
                        }
                    }
                    Err(e) if e.status == "panics" => findings.push("implementation_panics"),
                    Err(e) => return Err(e),
                }
            } else {
                findings.push("allowed_input_excluded");
            }
            let mut forbidden = Vec::new();
            for result in case.forbidden {
                let accepted = admitted
                    .then(|| self.accepts(search, &inputs, result))
                    .transpose()?;
                if accepted == Some(true) && !findings.contains(&"forbidden_result_accepted") {
                    findings.push("forbidden_result_accepted");
                }
                forbidden.push(Outcome { result, accepted });
            }
            examples.push(Example {
                inputs,
                allowed: true,
                expected: Some(case.expected),
                admitted,
                expected_accepted,
                actual,
                actual_accepted,
                forbidden,
                findings,
            });
        }
        for inputs in review.rejected {
            search.remaining()?;
            let admitted = self.admits(search, &inputs)?;
            examples.push(Example {
                inputs,
                allowed: false,
                expected: None,
                admitted,
                expected_accepted: None,
                actual: None,
                actual_accepted: None,
                forbidden: vec![],
                findings: if admitted {
                    vec!["rejected_input_admitted"]
                } else {
                    vec![]
                },
            });
        }
        Ok(examples)
    }
}

#[derive(Default, Serialize)]
pub(super) struct Evidence {
    pub domains: Vec<Value>,
    pub differences: Vec<Value>,
    pub comparisons: usize,
}

impl Evidence {
    pub fn compare(
        &mut self,
        search: &Search,
        after: &Subject<'_>,
        examples: &[Example],
        post: bool,
    ) -> Check<()> {
        for example in examples {
            search.remaining()?;
            let inputs = &example.inputs;
            let was = example.admitted;
            let now = after.admits(search, inputs)?;
            self.domains.push(json!({
                "inputs": inputs, "allowed": example.allowed, "before": was, "after": now
            }));
            if !post {
                self.comparisons += 1;
                if was != now {
                    let reason = match (example.allowed, now) {
                        (true, false) => "lost_allowed_input",
                        (false, true) => "admitted_rejected_input",
                        (true, true) => "restored_allowed_input",
                        (false, false) => "excluded_rejected_input",
                    };
                    self.differences.push(json!({
                        "reason": reason, "inputs": inputs, "allowed": example.allowed,
                        "before": was, "after": now
                    }));
                }
                continue;
            }
            if !was || !now || !example.allowed {
                continue;
            }
            let mut compare = |result: Scalar, before: bool, expected: bool| -> Check<()> {
                let accepted = after.accepts(search, inputs, result)?;
                self.comparisons += 1;
                if before != accepted {
                    let reason = match (expected, accepted) {
                        (true, false) => "lost_expected_result",
                        (false, true) => "admitted_forbidden_result",
                        (true, true) => "restored_expected_result",
                        (false, false) => "excluded_forbidden_result",
                    };
                    self.differences.push(json!({
                        "reason": reason, "inputs": inputs, "result": result,
                        "expected": example.expected, "before": before, "after": accepted
                    }));
                }
                Ok(())
            };
            if let (Some(result), Some(before)) = (example.expected, example.expected_accepted) {
                compare(result, before, true)?;
            }
            for negative in &example.forbidden {
                if let Some(before) = negative.accepted {
                    compare(negative.result, before, false)?;
                }
            }
        }
        Ok(())
    }
}
