//! A guard is queried on the paths that actually evaluate it. The result
//! is a free variable of the declared return type, never the function body.
use super::{
    Check, Problem,
    query::{Answer, Parameter, Search, witness},
    source::{Subject, clauses, tail},
};
use serde_json::{Value, json};
use syn::{BinOp, Expr};

struct Checks<'a, 'b> {
    subject: &'a Subject<'b>,
    search: &'a Search,
    params: Vec<Parameter>,
    part: &'static str,
    rows: Vec<Value>,
}

impl Checks<'_, '_> {
    fn add(&mut self, kind: &str, condition: &str, path: &str, when: bool) -> Check<()> {
        if self.rows.len() >= 128 {
            return Err(Problem::unsupported(
                "Too many clauses or branches to challenge.",
            ));
        }
        let test = if when {
            format!("({condition})")
        } else {
            format!("!({condition})")
        };
        let predicate = format!("({path}) && {test}");
        let mut row = json!({
            "kind": kind, "contract": self.part, "expression": condition,
            "path": path, "when": when,
        });
        match self.search.ask(&self.params, &predicate) {
            Ok(Answer::Witness(values)) => {
                row["status"] = json!(match kind {
                    "guard" => "reachable_guard",
                    "satisfiability" => "satisfiable",
                    _ => "falsifiable",
                });
                row["witness"] = witness(&values, self.subject.inputs.len());
                row["reason"] = json!("Found an assignment on this path.");
            }
            Ok(Answer::Impossible(basis)) => {
                let (status, reason) = match kind {
                    "guard" => ("unreachable_guard", "No assignment reaches this branch."),
                    "satisfiability" => (
                        "impossible_result",
                        "No result on any admitted input satisfies this predicate.",
                    ),
                    "clause"
                        if matches!(
                            self.search.ask(&self.params, path)?,
                            Answer::Impossible(_)
                        ) =>
                    {
                        (
                            "unreachable_clause",
                            "Earlier conditions prevent evaluation of this clause.",
                        )
                    }
                    _ => ("tautology", "The predicate cannot be false on this path."),
                };
                row["status"] = json!(status);
                row["reason"] = json!(reason);
                row["basis"] = json!(basis);
            }
            Err(e) if matches!(kind, "predicate" | "satisfiability") && e.status != "bounded" => {
                return Err(e);
            }
            Err(e) if e.status != "timeout" => {
                row["status"] = json!(e.status);
                row["reason"] = json!(e.reason);
                row["witness"] = json!(e.witness);
            }
            Err(e) => return Err(e),
        }
        self.rows.push(row);
        Ok(())
    }

    fn branch(&mut self, path: &str, guard: &Expr, when: bool, body: &Expr) -> Check<()> {
        let test = self.subject.text(guard);
        self.add("guard", test, path, when)?;
        let op = if when { "" } else { "!" };
        self.guards(&format!("({path}) && {op}({test})"), body)
    }

    fn guards(&mut self, path: &str, expr: &Expr) -> Check<()> {
        match expr {
            Expr::If(e) => {
                self.guards(path, &e.cond)?;
                self.branch(path, &e.cond, true, tail(&e.then_branch)?)?;
                if let Some((_, other)) = &e.else_branch {
                    self.branch(path, &e.cond, false, other)?;
                }
            }
            Expr::Binary(e) => {
                self.guards(path, &e.left)?;
                match e.op {
                    BinOp::And(_) => self.branch(path, &e.left, true, &e.right)?,
                    BinOp::Or(_) => self.branch(path, &e.left, false, &e.right)?,
                    _ => self.guards(path, &e.right)?,
                }
            }
            Expr::Block(e) => self.guards(path, tail(&e.block)?)?,
            Expr::Paren(e) => self.guards(path, &e.expr)?,
            Expr::Unary(e) => self.guards(path, &e.expr)?,
            _ => {}
        }
        Ok(())
    }

    fn predicate(&mut self, path: &str, expr: &Expr) -> Check<()> {
        self.add("predicate", self.subject.text(expr), path, false)?;
        let terms = clauses(expr);
        if terms.len() > 1 {
            let mut prefix = format!("({path})");
            for term in terms {
                // The right operand of && is evaluated only after every
                // earlier conjunct passed, possibly guarding arithmetic.
                let condition = self.subject.text(term.expr);
                self.add("clause", condition, &prefix, false)?;
                prefix.push_str(&format!(" && ({condition})"));
            }
        }
        self.guards(path, expr)
    }
}

pub(super) fn checks(subject: &Subject<'_>, search: &Search) -> Check<Vec<Value>> {
    let mut checks = Checks {
        subject,
        search,
        part: "requires",
        params: subject.inputs.clone(),
        rows: Vec::new(),
    };
    if let Some(pre) = &subject.requires {
        checks.predicate("true", pre)?;
    }
    checks.part = "ensures";
    checks.params.push(subject.result.clone());
    checks.add("satisfiability", subject.post(), subject.pre(), true)?;
    checks.predicate(subject.pre(), &subject.ensures)?;
    Ok(checks.rows)
}

pub(super) fn difference(
    before: &Subject<'_>,
    after: &Subject<'_>,
    search: &Search,
    post: bool,
) -> Check<Value> {
    let (params, question) = if post {
        (
            before.variables(),
            format!(
                "({}) && (({}) != ({}))",
                before.pre(),
                before.post(),
                after.post()
            ),
        )
    } else {
        (
            before.inputs.clone(),
            format!("({}) != ({})", before.pre(), after.pre()),
        )
    };
    match search.ask(&params, &question)? {
        Answer::Impossible(basis) => Ok(json!({"status": "equivalent", "basis": basis,
            "reason": "No assignment distinguishes these predicates on the checked domain."})),
        Answer::Witness(values) => {
            let mut evidence = witness(&values, before.inputs.len());
            let inputs = &values[..before.inputs.len()];
            let evaluate = |s: &Subject<'_>| -> Check<bool> {
                let admitted = s.admits(search, inputs)?;
                if !post {
                    return Ok(admitted);
                }
                if !admitted {
                    return Err(Problem::unsupported(
                        "A result witness was outside the input domain.",
                    ));
                }
                s.accepts(search, inputs, values[inputs.len()])
            };
            let (old, new) = (evaluate(before)?, evaluate(after)?);
            if old == new {
                return Err(Problem::unsupported(
                    "The reported difference did not reproduce.",
                ));
            }
            evidence["before"] = json!(old);
            evidence["after"] = json!(new);
            Ok(json!({"status": "different", "witness": evidence,
                "reason": "The two predicates disagree on this assignment."}))
        }
    }
}
