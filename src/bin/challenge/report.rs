use super::{Problem, examples::Evidence, source::Edit};
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Serialize)]
pub(super) struct Mutation {
    #[serde(flatten)]
    pub edit: Edit,
    pub source_sha256: Option<String>,
    pub precondition: Value,
    pub status: &'static str,
    pub reason: String,
    pub analysis: Value,
    #[serde(flatten)]
    pub evidence: Evidence,
}

#[derive(Default, Serialize)]
pub(super) struct Report {
    pub function: Option<String>,
    pub source_sha256: Option<String>,
    pub examples_sha256: Option<String>,
    pub original: Value,
    pub mutations: Vec<Mutation>,
    #[serde(skip)]
    pub planned: usize,
    #[serde(skip)]
    pub findings: usize,
}

impl Report {
    fn count(&self, status: &str) -> usize {
        self.mutations
            .iter()
            .filter(|row| row.status == status)
            .count()
    }

    fn checks(&self) -> impl Iterator<Item = &Value> {
        self.original["checks"].as_array().into_iter().flatten()
    }

    fn findings_in(&self, status: &str) -> usize {
        self.checks().filter(|row| row["status"] == status).count()
    }

    fn summary(&self) -> Value {
        let tautologies = self.findings_in("tautology");
        let guards = self.findings_in("unreachable_guard");
        let clauses = self.findings_in("unreachable_clause");
        let impossible = self.findings_in("impossible_result");
        let mut summary = json!({
            "planned": self.planned, "attempted": self.mutations.len(),
            "not_run": self.planned - self.mutations.len(),
            "example_findings": self.findings, "tautologies": tautologies,
            "unreachable_guards": guards, "unreachable_clauses": clauses,
            "impossible_results": impossible,
            "findings": self.findings + tautologies + guards + clauses + impossible,
        });
        for kind in [
            "detected",
            "survived",
            "equivalent",
            "missing_oracle",
            "invalid_edit",
            "bounded",
            "unsupported",
            "timeout",
        ] {
            summary[kind] = json!(self.count(kind));
        }
        summary
    }

    fn outcome(&self) -> (u8, &'static str, &'static str) {
        if self.count("timeout") != 0 {
            return (124, "timeout", "The challenge time limit expired.");
        }
        if self.original["examples"]
            .as_array()
            .is_none_or(Vec::is_empty)
        {
            return (8, "missing_oracle", "No reviewed examples were supplied.");
        }
        if self.checks().any(|c| {
            matches!(
                c["status"].as_str(),
                Some("bounded" | "unsupported" | "panics")
            )
        }) || self
            .mutations
            .iter()
            .any(|m| !matches!(m.status, "detected" | "equivalent" | "survived"))
        {
            return (8, "incomplete", "Some checks lack conclusive evidence.");
        }
        if self.findings != 0
            || self.checks().any(|c| {
                matches!(
                    c["status"].as_str(),
                    Some(
                        "unreachable_guard"
                            | "unreachable_clause"
                            | "tautology"
                            | "impossible_result"
                    )
                )
            })
            || self.count("survived") != 0
        {
            return (
                5,
                "review_required",
                "Review the original findings and any surviving edits.",
            );
        }
        (
            0,
            "challenged",
            "The examples distinguished every non-equivalent edit. This does not establish correctness.",
        )
    }

    pub fn print(&self, error: Option<Problem>, machine: bool) -> Result<(), (u8, String)> {
        let (code, status, reason) = match &error {
            Some(e) => {
                let code = match e.status {
                    "input_error" => 2,
                    "timeout" => 124,
                    _ => 8,
                };
                (code, e.status, e.reason.as_str())
            }
            None => self.outcome(),
        };
        let summary = self.summary();
        if machine {
            let mut value = json!(self);
            value["version"] = json!(env!("CARGO_PKG_VERSION"));
            value["status"] = json!(status);
            value["exit_code"] = json!(code);
            value["review_required"] = json!(code != 0);
            value["verified"] = json!(false);
            value["file_verified"] = json!(false);
            value["method"] = json!("scalar_analysis");
            value["proof"] = json!("not_run");
            value["pbt"] = json!("not_run");
            value["implementation_mutation_score"] = Value::Null;
            value["reason"] = json!(reason);
            value["error"] = json!(error);
            value["summary"] = summary;
            println!("{value}");
        } else {
            println!(
                "challenge {} status={status} method=scalar_analysis verified=false",
                self.function.as_deref().unwrap_or("-")
            );
            for case in self.original["examples"].as_array().into_iter().flatten() {
                println!(
                    "  inputs={} allowed={} admitted={} expected={} actual={} actual_accepted={} findings={}",
                    case["inputs"],
                    case["allowed"],
                    case["admitted"],
                    case["expected"],
                    case["actual"],
                    case["actual_accepted"],
                    case["findings"]
                );
                for wrong in case["forbidden"].as_array().into_iter().flatten() {
                    if wrong["accepted"] == true {
                        println!("    accepted forbidden result {}", wrong["result"]);
                    }
                }
            }
            for c in self.checks() {
                if !matches!(
                    c["status"].as_str(),
                    Some("falsifiable" | "reachable_guard" | "satisfiable")
                ) {
                    let branch = if c["kind"] == "guard" {
                        format!(" when={}", c["when"])
                    } else {
                        String::new()
                    };
                    println!(
                        "  {} {} {}{branch} on path {}. {}",
                        c["contract"].as_str().unwrap_or_default(),
                        c["status"].as_str().unwrap_or_default(),
                        c["expression"],
                        c["path"],
                        c["reason"].as_str().unwrap_or_default()
                    );
                }
            }
            for m in &self.mutations {
                println!(
                    "  {} {} {} {:?} -> {:?}",
                    m.status, m.edit.contract, m.edit.kind, m.edit.before, m.edit.after
                );
                if m.status != "detected" {
                    println!("    {}", m.reason);
                }
                for change in &m.evidence.differences {
                    let result = change
                        .get("result")
                        .map_or_else(String::new, |r| format!(" result={r}"));
                    println!(
                        "    {} inputs={}{result} before={} after={}",
                        change["reason"].as_str().unwrap_or_default(),
                        change["inputs"],
                        change["before"],
                        change["after"]
                    );
                }
                if m.evidence.differences.is_empty()
                    && let Some(witness) = m.analysis.get("witness")
                {
                    println!("    witness={witness}");
                }
            }
            println!(
                "  findings={} edits={} detected={} survived={} equivalent={} incomplete={}",
                summary["findings"],
                self.planned,
                summary["detected"],
                summary["survived"],
                summary["equivalent"],
                self.planned
                    - self.count("detected")
                    - self.count("survived")
                    - self.count("equivalent")
            );
            if let Some(witness) = error.as_ref().and_then(|e| e.witness.as_ref()) {
                println!("  witness={witness}");
            }
            println!("{reason}");
        }
        if code == 0 {
            Ok(())
        } else {
            Err((code, format!("challenge {status}")))
        }
    }
}
