//! Fix the exact inventory from the verification plan before asking Lean.
use super::{Declaration, Record, oversized};
use crate::{
    CallSite, Error, Report, Selected, Theorem,
    input::{Input, Target},
};
use std::collections::{HashMap, HashSet};

fn mismatch() -> Error {
    Error::Evidence("incomplete or inconsistent declaration inspection".into())
}

pub(crate) struct Plan<'a>(Vec<Expected<'a>>);

struct Expected<'a> {
    target: &'a str,
    name: String,
    role: &'static str,
    kind: Kind<'a>,
    required: Vec<String>,
}

enum Kind<'a> {
    Definition,
    Theorem,
    Obligation {
        goals: usize,
        axioms: HashSet<&'a str>,
    },
}

// checked_with_calls has already audited these records. Keep the individual
// goal counts, and compare each axiom set with the new environment lookup
// as well as the original aggregate in Report.
struct Records<'a> {
    counts: HashMap<&'a str, &'a str>,
    specs: HashMap<&'a str, &'a str>,
    calls: HashMap<&'a str, &'a str>,
}

fn records<'a>(log: &'a str, prefix: &str) -> Result<HashMap<&'a str, &'a str>, Error> {
    let mut entries = HashMap::new();
    for line in log.lines().filter_map(|line| line.strip_prefix(prefix)) {
        let (name, value) = line.split_once(' ').ok_or_else(mismatch)?;
        if entries.insert(name, value).is_some() {
            return Err(mismatch());
        }
    }
    Ok(entries)
}

impl<'a> Records<'a> {
    fn obligations(
        &mut self,
        target: &'a str,
        theorem: &Theorem,
        guarded: bool,
        rows: &mut Vec<Expected<'a>>,
    ) -> Result<(), Error> {
        let mut total = 0usize;
        let mut union = HashSet::new();
        let mut obligations = vec![(target.to_owned(), "spec", "spec_proof", &mut self.specs)];
        if guarded {
            obligations.push((
                format!("{target}.calls"),
                "calls",
                "calls_proof",
                &mut self.calls,
            ));
        }
        for (label, part, role, audit) in obligations {
            let spec = format!("subject.{target}.{part}");
            let name = format!("{spec}.proof");
            let goals = self
                .counts
                .remove(label.as_str())
                .and_then(|n| n.parse().ok())
                .ok_or_else(mismatch)?;
            let list = audit.remove(name.as_str()).ok_or_else(mismatch)?;
            let axioms: HashSet<_> = list.split(',').filter(|_| !list.is_empty()).collect();
            total = total.checked_add(goals).ok_or_else(mismatch)?;
            union.extend(axioms.iter().copied());
            rows.push(Expected {
                target,
                name,
                role,
                kind: Kind::Obligation { goals, axioms },
                required: vec![spec],
            });
        }
        if theorem.name != format!("subject.{target}.spec.proof")
            || total != theorem.conditions
            || union != theorem.axioms.iter().map(String::as_str).collect()
        {
            return Err(mismatch());
        }
        Ok(())
    }
}

impl<'a> Plan<'a> {
    pub(crate) fn new(
        input: &'a Input<'_>,
        selected: &[Selected],
        report: &Report,
        log: &'a str,
        audit: &'a str,
    ) -> Result<Self, Error> {
        let mut transcripts = Records {
            counts: records(log, "VERIFICABLE GOALS ")?,
            specs: records(audit, "VERIFICABLE CHECKED ")?,
            calls: records(audit, "VERIFICABLE DOMAIN ")?,
        };
        let mut rows = Vec::new();
        // The proof path has compared this list with the eligibility plan
        // derived from the original Rust, before all three kernel replays.
        let mut semantic = audit
            .lines()
            .filter_map(|line| line.strip_prefix("VERIFICABLE SEMANTICS subject."))
            .peekable();
        let conditional: HashSet<_> = input
            .targets
            .iter()
            .filter(|t| t.requires)
            .map(|t| t.name.as_str())
            .collect();
        if input.targets.is_empty()
            || input.targets.len() != report.theorems.len()
            || (!selected.is_empty()
                && !selected
                    .iter()
                    .map(|s| &s.extracted)
                    .eq(input.targets.iter().map(|t| &t.name)))
        {
            return Err(mismatch());
        }
        for (i, (t, theorem)) in input.targets.iter().zip(&report.theorems).enumerate() {
            let target = t.name.as_str();
            let sites = input
                .direct_calls
                .get(target)
                .map_or(&[][..], Vec::as_slice);
            let guards: Vec<_> = sites
                .iter()
                .filter(|s| conditional.contains(s.callee.as_str()))
                .map(|s| format!("subject.{}.pre", s.callee))
                .collect();
            transcripts.obligations(target, theorem, !guards.is_empty(), &mut rows)?;

            let method = selected.get(i).and_then(|s| s.method.as_deref());
            declarations(&mut rows, t, sites, method, guards);
            if semantic.next_if_eq(&target).is_some() {
                expressions(&mut rows, t);
            }
        }
        if semantic.next().is_some()
            || !transcripts.counts.is_empty()
            || !transcripts.specs.is_empty()
            || !transcripts.calls.is_empty()
        {
            return Err(mismatch());
        }
        Ok(Self(rows))
    }

    pub(super) fn names(&self, budget: usize) -> Result<String, Error> {
        let mut names = String::new();
        for row in &self.0 {
            names.push_str(&row.name);
            names.push('\n');
            if names.len() > budget {
                return Err(oversized());
            }
        }
        Ok(names)
    }

    pub(super) fn decode(self, text: &str, budget: usize) -> Result<Vec<Declaration>, Error> {
        if text.len() > budget {
            return Err(oversized());
        }
        let mut lines = text.lines();
        let mut declarations = Vec::new();
        for expected in self.0 {
            let line = lines.next().ok_or_else(mismatch)?;
            let record: Record = serde_json::from_str(line).map_err(|_| mismatch())?;
            declarations.push(expected.check(record)?);
        }
        if lines.next().is_some() || !text.ends_with('\n') {
            return Err(mismatch());
        }
        Ok(declarations)
    }
}

// Match the existing correspondence and call audits. Include the concrete
// definitions on both sides and check that Lean reported their direct links.
fn declarations<'a>(
    rows: &mut Vec<Expected<'a>>,
    t: &'a Target,
    sites: &[CallSite],
    method: Option<&str>,
    mut guards: Vec<String>,
) {
    use Kind::{Definition, Theorem};
    let target = t.name.as_str();
    let subject = format!("subject.{target}");
    let source = format!("Verificable.Source.{target}");
    let mut add = |kind, role, name, required| {
        rows.push(Expected {
            target,
            name,
            role,
            kind,
            required,
        });
    };
    let mut actual = vec![subject.clone(), format!("{subject}.post")];
    let mut model = vec![format!("{source}.body"), format!("{source}.post")];
    if t.requires {
        actual.push(format!("{subject}.pre"));
        model.push(format!("{source}.pre"));
    }
    add(
        Theorem,
        "source_correct",
        format!("{source}.correct"),
        model.clone(),
    );
    add(
        Definition,
        "extracted_spec",
        format!("{subject}.spec"),
        actual.clone(),
    );
    let mut bridge = actual.clone();
    bridge.push(format!("{subject}.spec"));
    add(
        Theorem,
        "spec_correspondence",
        format!("{subject}.spec.correspondence"),
        bridge,
    );
    let roles = [
        ("extracted_body", "source_body", "source_body_eq"),
        ("extracted_post", "source_post", "source_post_eq"),
        ("extracted_pre", "source_pre", "source_pre_eq"),
    ];
    for ((lhs, rhs), (extracted, original, eq)) in actual.into_iter().zip(model).zip(roles) {
        add(
            Theorem,
            eq,
            format!("{rhs}_eq"),
            vec![lhs.clone(), rhs.clone()],
        );
        let mut extracted_deps = Vec::new();
        let mut source_deps = Vec::new();
        if lhs == subject {
            for site in sites {
                extracted_deps.push(format!("subject.{}", site.callee));
                source_deps.push(format!("Verificable.Source.{}.body", site.callee));
            }
            if let Some(method) = method {
                extracted_deps.push(format!("subject.{method}"));
            }
            if t.scalar_loop.is_some() {
                extracted_deps.push(format!("{subject}_loop"));
            }
        }
        add(Definition, extracted, lhs, extracted_deps);
        add(Definition, original, rhs, source_deps);
    }
    if !guards.is_empty() {
        guards.push("Verificable.requireCall".to_owned());
        guards.push(format!("{subject}.post"));
        if t.requires {
            guards.push(format!("{subject}.pre"));
        }
        add(Definition, "calls_spec", format!("{subject}.calls"), guards);
    }
    if !sites.is_empty() && !matches!(sites, [s] if s.forwarding.is_some()) {
        let lhs = format!("{source}.extractedCalls");
        let rhs = format!("{source}.sourceCalls");
        add(
            Theorem,
            "source_calls_eq",
            format!("{source}.calls_eq"),
            vec![lhs.clone(), rhs.clone()],
        );
        add(Definition, "extracted_calls", lhs, vec![]);
        add(Definition, "source_calls", rhs, vec![]);
    }
    if t.borrow_observer {
        let observer = format!("subject._verificable_after_{target}");
        add(
            Theorem,
            "source_borrows_eq",
            format!("{source}.after_eq"),
            vec![observer.clone(), format!("{source}.body")],
        );
        add(
            Definition,
            "extracted_borrow_observer",
            observer,
            vec![subject.clone()],
        );
    }
    if let Some(method) = method {
        add(
            Theorem,
            "source_layout",
            format!("Verificable.Source.layout_{target}"),
            vec![],
        );
        add(
            Definition,
            "extracted_method",
            format!("subject.{method}"),
            vec![],
        );
    }
    if t.scalar_loop.is_some() {
        let body = format!("{subject}_loop.body");
        add(
            Definition,
            "extracted_loop",
            format!("{subject}_loop"),
            vec![body.clone()],
        );
        add(Definition, "extracted_loop_body", body, vec![]);
    }
}

// Inspect both the syntax tree and its two unconditional bridges. An
// additional proof about a body does not increase the user's theorem count.
fn expressions<'a>(rows: &mut Vec<Expected<'a>>, t: &'a Target) {
    let target = t.name.as_str();
    let prefix = format!("Verificable.Semantics.Subjects.{target}");
    let mut required = vec!["Verificable.Semantics.Eval".to_owned()];
    for (part, tree, compile, iff) in [
        (
            "body",
            "semantic_body",
            "semantic_body_compile",
            "semantic_body_iff",
        ),
        (
            "pre",
            "semantic_pre",
            "semantic_pre_compile",
            "semantic_pre_iff",
        ),
        (
            "post",
            "semantic_post",
            "semantic_post_compile",
            "semantic_post_iff",
        ),
    ] {
        if part == "pre" && !t.requires {
            continue;
        }
        let name = format!("{prefix}.{part}");
        let mut actual = format!("subject.{target}");
        if part != "body" {
            actual.push('.');
            actual.push_str(part);
        }
        required.push(name.clone());
        rows.push(Expected {
            target,
            name: name.clone(),
            role: tree,
            kind: Kind::Definition,
            required: vec!["Verificable.Semantics.Expr".to_owned()],
        });
        rows.push(Expected {
            target,
            name: format!("{name}_compile"),
            role: compile,
            kind: Kind::Theorem,
            required: vec![
                name.clone(),
                "Verificable.Semantics.compile".to_owned(),
                format!("Verificable.Source.{target}.{part}"),
            ],
        });
        rows.push(Expected {
            target,
            name: format!("{name}_iff"),
            role: iff,
            kind: Kind::Theorem,
            required: vec![
                name,
                actual,
                "Verificable.Semantics.Eval".to_owned(),
                "Verificable.Semantics.Outcome.toRustM".to_owned(),
            ],
        });
    }
    rows.push(Expected {
        target,
        name: format!("{prefix}.correct"),
        role: "semantic_correct",
        kind: Kind::Theorem,
        required,
    });
}

fn ordered_names(names: &[String]) -> bool {
    names
        .iter()
        .all(|n| !n.trim().is_empty() && !n.contains(char::is_control))
        && names.windows(2).all(|w| w[0] < w[1])
}

impl Expected<'_> {
    fn check(self, record: Record) -> Result<Declaration, Error> {
        let Record {
            name,
            kind,
            ty,
            value,
            dependencies,
            axioms,
        } = record;
        if name != self.name
            || ty.trim().is_empty()
            || ty.contains('⋯')
            || value.contains('⋯')
            || dependencies.is_empty()
            || !ordered_names(&dependencies)
            || !ordered_names(&axioms)
            || axioms
                .iter()
                .any(|a| !matches!(a.as_str(), "propext" | "Classical.choice" | "Quot.sound"))
            || self
                .required
                .iter()
                .any(|n| dependencies.binary_search(n).is_err())
        {
            return Err(mismatch());
        }
        let (expected, goals) = match self.kind {
            Kind::Definition if !value.trim().is_empty() && axioms.is_empty() => {
                ("definition", None)
            }
            Kind::Theorem if value.is_empty() => ("theorem", None),
            Kind::Obligation {
                goals,
                axioms: audited,
            } if value.is_empty() && audited == axioms.iter().map(String::as_str).collect() => {
                ("theorem", Some(goals))
            }
            _ => return Err(mismatch()),
        };
        if expected != kind {
            return Err(mismatch());
        }
        Ok(Declaration {
            target: self.target.to_owned(),
            name,
            kind: expected,
            role: self.role,
            ty,
            value: (!value.is_empty()).then_some(value),
            dependencies,
            axioms,
            goals,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Both real relay proofs currently close with zero goals and the same
    // axioms. Use distinct evidence to detect a swapped or copied record.
    #[test]
    fn obligations_keep_their_own_counts_and_axioms() {
        let plan = || {
            let mut records = Records {
                counts: HashMap::from([("relay", "2"), ("relay.calls", "1")]),
                specs: HashMap::from([("subject.relay.spec.proof", "propext")]),
                calls: HashMap::from([("subject.relay.calls.proof", "Quot.sound")]),
            };
            let report = Theorem {
                name: "subject.relay.spec.proof".into(),
                conditions: 3,
                axioms: vec!["propext".into(), "Quot.sound".into()],
            };
            let mut rows = vec![];
            records
                .obligations("relay", &report, true, &mut rows)
                .unwrap();
            Plan(rows)
        };
        let log = r#"{"name":"subject.relay.spec.proof","type":"spec","kind":"theorem","value":"","dependencies":["subject.relay.spec"],"axioms":["propext"]}
{"name":"subject.relay.calls.proof","type":"calls","kind":"theorem","value":"","dependencies":["subject.relay.calls"],"axioms":["Quot.sound"]}
"#;
        let rows = plan().decode(log, log.len()).unwrap();
        assert_eq!((rows[0].role, rows[0].goals), ("spec_proof", Some(2)));
        assert_eq!((rows[1].role, rows[1].goals), ("calls_proof", Some(1)));
        assert_eq!(rows[0].axioms, ["propext"]);
        assert_eq!(rows[1].axioms, ["Quot.sound"]);
        let swapped = log
            .replace("propext", "@")
            .replace("Quot.sound", "propext")
            .replace('@', "Quot.sound");
        assert!(plan().decode(&swapped, swapped.len()).is_err());
    }
}
