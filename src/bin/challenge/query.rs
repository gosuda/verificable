//! Ask the same bounded scalar checker as scan. A query is only a search
//! predicate. It never goes to the verifier, PBT harness or Rust compiler.
use super::{Check, Problem};
use proc_macro2::{TokenStream, TokenTree};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{fmt::Write, time::Instant};
use verificable::Precondition;

#[derive(Clone, Copy, Debug, Deserialize, Serialize, PartialEq, Eq, Hash)]
#[serde(untagged)]
pub(super) enum Scalar {
    Bool(bool),
    Number(u64),
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub(super) struct Parameter {
    pub name: String,
    pub ty: String,
}

impl Parameter {
    pub fn bounds(&self) -> [Scalar; 2] {
        let max = match self.ty.as_str() {
            "u8" => u64::from(u8::MAX),
            "u16" => u64::from(u16::MAX),
            "u32" => u64::from(u32::MAX),
            "u64" => u64::MAX,
            "bool" => return [Scalar::Bool(false), Scalar::Bool(true)],
            _ => unreachable!("only validated scalar parameters reach the search"),
        };
        [Scalar::Number(0), Scalar::Number(max)]
    }

    pub fn accepts(&self, value: Scalar) -> bool {
        match (self.bounds()[1], value) {
            (Scalar::Bool(_), Scalar::Bool(_)) => true,
            (Scalar::Number(max), Scalar::Number(n)) => n <= max,
            _ => false,
        }
    }
}

pub(super) enum Answer {
    Witness(Vec<Scalar>),
    Impossible(String),
}

pub(super) struct Search {
    pub deadline: Instant,
}

impl Search {
    pub fn remaining(&self) -> Check<()> {
        if Instant::now() >= self.deadline {
            return Err(Problem::new("timeout", "The challenge time limit expired."));
        }
        Ok(())
    }

    // Only the requires expression is queried. A fresh, unrelated scalar
    // signature gives scan the types of the free variables, including an
    // independent result when asking about a postcondition.
    pub fn ask(&self, params: &[Parameter], predicate: &str) -> Check<Answer> {
        self.remaining()?;
        let mut signature = String::new();
        for p in params {
            let _ = write!(signature, "{}: {},", p.name, p.ty);
        }
        if params.is_empty() {
            signature.push_str("unused: bool");
        }
        let source = format!(
            "#[hax_lib::requires({predicate})]\n\
             #[hax_lib::ensures(|answer| answer)]\n\
             fn scalar_query({signature}) -> bool {{ true }}"
        );
        let scan = verificable::scan(&source, Some("scalar_query"))
            .map_err(|_| Problem::unsupported("The query exceeds the scalar scan limits."))?;
        self.remaining()?;
        let [target] = scan.targets.as_slice() else {
            return Err(Problem::unsupported("Unsupported scalar query."));
        };
        match &target.precondition {
            Precondition::Witness(values) if scan.blockers.is_empty() => {
                if values.len() != params.len().max(1) {
                    return Err(Problem::unsupported("Incomplete scalar witness."));
                }
                let mut witness = Vec::new();
                for (p, (name, literal)) in params.iter().zip(values) {
                    let value = serde_json::from_str(literal)
                        .map_err(|_| Problem::unsupported("Invalid scalar witness."))?;
                    if *name != p.name || !p.accepts(value) {
                        return Err(Problem::unsupported("Inconsistent scalar witness."));
                    }
                    witness.push(value);
                }
                Ok(Answer::Witness(witness))
            }
            Precondition::Impossible(reason) => Ok(Answer::Impossible(reason.clone())),
            Precondition::Unknown(reason) => Err(Problem::unresolved(reason)),
            Precondition::Panics { inputs, .. } => {
                let mut problem =
                    Problem::new("panics", "Arithmetic overflow or division by zero.");
                problem.witness = Some(assignments(inputs));
                Err(problem)
            }
            _ => Err(Problem::unsupported("The scalar query was blocked.")),
        }
    }

    pub fn truth(&self, expression: &str, params: &[Parameter], values: &[Scalar]) -> Check<bool> {
        let fixed = substitute(expression, params, values)?;
        self.ask(&[], &fixed)
            .map(|answer| matches!(answer, Answer::Witness(_)))
            .map_err(|mut problem| {
                // The closed predicate needs a dummy argument for scan.
                // Report the original inputs if a fixed case faults.
                if problem.status == "panics" {
                    problem.witness = Some(
                        params
                            .iter()
                            .zip(values)
                            .map(|(p, v)| json!({"name": p.name, "value": v}))
                            .collect(),
                    );
                }
                problem
            })
    }

    pub fn result(
        &self,
        body: &str,
        inputs: &[Parameter],
        values: &[Scalar],
        result: &Parameter,
    ) -> Check<Scalar> {
        let body = substitute(body, inputs, values)?;
        let condition = format!("{} == ({body})", result.name);
        match self.ask(std::slice::from_ref(result), &condition)? {
            Answer::Witness(values) => Ok(values[0]),
            Answer::Impossible(_) => Err(Problem::unsupported("Cannot evaluate the return value.")),
        }
    }
}

pub(super) fn assignments(inputs: &[(String, String)]) -> Value {
    inputs
        .iter()
        .map(|(name, value)| json!({"name": name, "value": value}))
        .collect()
}

// Only single expressions without bindings or calls reach this point.
// Pin every read to a typed literal before asking about one example. Keeping
// the original width is essential for arithmetic and short circuiting.
fn substitute(expression: &str, params: &[Parameter], values: &[Scalar]) -> Check<String> {
    fn identifiers(stream: TokenStream, spans: &mut Vec<proc_macro2::Ident>) {
        for token in stream {
            match token {
                TokenTree::Group(group) => identifiers(group.stream(), spans),
                TokenTree::Ident(ident) => spans.push(ident),
                _ => {}
            }
        }
    }
    let tokens = expression
        .parse()
        .map_err(|_| Problem::unsupported("Invalid expression."))?;
    let mut names = Vec::new();
    identifiers(tokens, &mut names);
    let mut fixed = String::new();
    let mut start = 0;
    for id in names {
        let Some(index) = params.iter().position(|p| id == p.name) else {
            continue;
        };
        let range = id.span().byte_range();
        let prefix = expression
            .get(start..range.start)
            .ok_or_else(|| Problem::unsupported("Invalid binding location."))?;
        fixed.push_str(prefix);
        match values[index] {
            Scalar::Bool(value) => fixed.push_str(if value { "true" } else { "false" }),
            Scalar::Number(n) => {
                let _ = write!(fixed, "{n}{}", params[index].ty);
            }
        }
        start = range.end;
    }
    fixed.push_str(&expression[start..]);
    Ok(fixed)
}

pub(super) fn witness(values: &[Scalar], inputs: usize) -> Value {
    let mut evidence = json!({"inputs": &values[..inputs]});
    if let Some(result) = values.get(inputs) {
        evidence["result"] = json!(result);
    }
    evidence
}
