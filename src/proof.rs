use crate::{Error, Mode, Report, Theorem, input::Target};
use std::fmt::Write;

const PRELUDE: &str = r#"import Subject.Extraction
import Hax
import Vermilion.Obligations
import Audit
open CoreModels Aeneas
open Aeneas.Std hiding namespace core alloc
open RustM ControlFlow Error
open Std.Do
set_option trace.vrml.ladder true
set_option maxHeartbeats 4000000
namespace subject
"#;

/// Use hax's theorem statements verbatim except for layout. Never infer a
/// replacement proposition from the Rust names or the example contracts.
pub(crate) fn scripts(targets: &[Target], template: &str) -> Result<(String, String), Error> {
    let mut lines = template
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty());
    let mut statements = Vec::new();
    while let Some(line) = lines.next() {
        if line.starts_with("theorem ") {
            return Err(Error::Evidence("hax theorem without @[spec]".into()));
        }
        if line != "@[spec]" {
            continue;
        }
        let Some(header) = lines.next().filter(|l| l.starts_with("theorem ")) else {
            return Err(Error::Evidence(
                "expected one hax theorem after @[spec]".into(),
            ));
        };
        let mut statement = header.to_owned();
        while !statement.contains(":=") {
            let Some(next) = lines.next() else {
                return Err(Error::Evidence("unterminated obligation".into()));
            };
            statement.push(' ');
            statement.push_str(next);
        }
        let Some(statement) = statement.strip_suffix(" := by sorry") else {
            return Err(Error::Evidence("unexpected hax proof template".into()));
        };
        statements.push(statement.to_owned());
    }
    if targets.is_empty()
        || statements.len() != targets.len()
        || template.matches(":= by sorry").count() != targets.len()
    {
        return Err(Error::Evidence(format!(
            "expected {} obligations, found {}",
            targets.len(),
            statements.len()
        )));
    }
    let mut script = String::from(PRELUDE);
    let mut audit = String::from("import VerificableProof\nimport Audit\n");
    for target in targets {
        let name = &target.name;
        let prefix = format!("theorem {name}.spec.proof ");
        let escaped = format!("theorem «{name}».spec.proof ");
        let statement = statements
            .iter()
            .find(|line| line.starts_with(&prefix) || line.starts_with(&escaped))
            .ok_or_else(|| Error::Evidence(format!("missing hax obligation for {name}")))?;
        let pre = if target.requires {
            format!(" _root_.subject.{name}.pre")
        } else {
            String::new()
        };
        writeln!(
            script,
            r#"
{statement} := by
  unfold _root_.subject.{name}.spec _root_.subject.{name}
  unfold _root_.subject.{name}.post{pre}
  verificable_goals "{name}" => hax_mvcgen
  all_goals trace_state
  all_goals vrml"#
        )
        .unwrap();
        writeln!(
            audit,
            r#"
#print axioms subject.{name}.spec.proof
run_cmd Verificable.audit `subject.{name} {} {}"#,
            target.arity, target.requires
        )
        .unwrap();
    }
    script.push_str("\nend subject\n");
    Ok((script, audit))
}

/// Checking the declarations is only an intermediate state. Only a successful
/// replay of this exact module can turn it into a public verification report.
pub(crate) struct Audited(Report);

impl Audited {
    pub(crate) fn replayed(self, output: Result<String, Error>) -> Result<Report, Error> {
        if output?.trim() != "replaying VerificableProof" {
            return Err(Error::Evidence(
                "missing or unexpected Lean kernel replay".into(),
            ));
        }
        Ok(self.0)
    }
}

/// Require positive, per-declaration evidence in addition to the exit code.
pub(crate) fn checked(
    mode: Mode,
    targets: &[Target],
    log: &str,
    audit: &str,
) -> Result<Audited, Error> {
    let goals: Vec<_> = log
        .lines()
        .filter_map(|l| l.strip_prefix("VERIFICABLE GOALS "))
        .collect();
    let checks: Vec<_> = audit
        .lines()
        .filter_map(|l| l.strip_prefix("VERIFICABLE CHECKED "))
        .collect();
    if targets.is_empty() || goals.len() != targets.len() || checks.len() != targets.len() {
        return Err(Error::Evidence(
            "missing or unexpected Lean audit records".into(),
        ));
    }
    let mut proofs = Vec::new();
    for target in targets {
        let name = &target.name;
        let marker = format!("{name} ");
        let conditions = goals
            .iter()
            .find_map(|line| line.strip_prefix(&marker))
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n != 0)
            .ok_or_else(|| Error::Evidence(format!("missing residual goals for {name}")))?;
        let theorem = format!("subject.{name}.spec.proof");
        let marker = format!("{theorem} ");
        let axioms = checks
            .iter()
            .find_map(|line| line.strip_prefix(&marker))
            .ok_or_else(|| Error::Evidence(format!("missing axiom audit for {theorem}")))?;
        let mut allowed = Vec::new();
        for ax in axioms.split(',').filter(|_| !axioms.is_empty()) {
            if !matches!(ax, "propext" | "Classical.choice" | "Quot.sound")
                || allowed.iter().any(|item| item == ax)
            {
                return Err(Error::Evidence(format!("unapproved axiom in {theorem}")));
            }
            allowed.push(ax.to_owned());
        }
        proofs.push(Theorem {
            name: theorem,
            conditions,
            axioms: allowed,
        });
    }
    let rungs: Vec<_> = log
        .lines()
        .filter_map(|l| l.trim().strip_prefix("[vrml.ladder] discharged by "))
        .map(str::to_owned)
        .collect();
    if rungs.is_empty() || rungs.iter().any(|r| r.is_empty()) {
        return Err(Error::Evidence("no Vermilion ladder discharge".into()));
    }
    Ok(Audited(Report {
        mode,
        theorems: proofs,
        rungs,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn target() -> Target {
        Target {
            name: "by".into(),
            arity: 1,
            requires: true,
        }
    }

    const HEADER: &str =
        "@[spec]\ntheorem «by».spec.proof (n : Std.U8) : «by».spec n\n  := by sorry\n";

    #[test]
    fn keeps_the_statement_and_qualifies_references_to_lean_keywords() {
        let (proof, audit) = scripts(&[target()], HEADER).unwrap();
        assert!(proof.contains("theorem «by».spec.proof (n : Std.U8) : «by».spec n := by"));
        assert!(proof.contains("unfold _root_.subject.by.spec _root_.subject.by"));
        assert!(proof.contains("unfold _root_.subject.by.post _root_.subject.by.pre"));
        assert!(proof.contains("=> hax_mvcgen"));
        assert!(proof.contains("all_goals vrml"));
        assert!(!proof.contains("sorry"));
        assert!(audit.contains("Verificable.audit `subject.by 1 true"));
    }

    #[test]
    fn refuses_vacuous_missing_duplicate_or_unknown_obligations() {
        assert!(scripts(&[], "").is_err());
        for input in [
            String::new(),
            HEADER.repeat(2),
            HEADER.replace("«by»", "elsewhere"),
            HEADER.replace(":= by sorry", ""),
            HEADER.replace("@[spec]", "@[step]"),
            HEADER.replace("by sorry", "by trivial"),
        ] {
            assert!(
                matches!(scripts(&[target()], &input), Err(Error::Evidence(_))),
                "{input}"
            );
        }
    }

    #[test]
    fn no_verdict_without_goal_ladder_and_unique_approved_axiom_evidence() {
        let goals = "VERIFICABLE GOALS by 1\n[vrml.ladder] discharged by omega\n";
        let audit = "VERIFICABLE CHECKED subject.by.spec.proof propext,Quot.sound\n";
        let report = checked(Mode::Contracts, &[target()], goals, audit)
            .unwrap()
            .replayed(Ok("replaying VerificableProof\n".into()))
            .unwrap();
        assert_eq!(report.theorems[0].conditions, 1);
        assert_eq!(report.theorems[0].axioms, ["propext", "Quot.sound"]);
        assert_eq!(report.rungs, ["omega"]);
        for bad in [
            String::new(),
            goals.replace(" 1", " 0"),
            goals.replace("vrml.ladder", "noop"),
            goals.repeat(2),
        ] {
            assert!(checked(Mode::Contracts, &[target()], &bad, audit).is_err());
        }
        for bad in [
            String::new(),
            audit.repeat(2),
            audit.replace(".by.", ".elsewhere."),
            audit.replace("propext", "sorryAx"),
            audit.replace("propext", "unapproved"),
            audit.replace("propext", "Quot.sound"),
        ] {
            assert!(checked(Mode::Contracts, &[target()], goals, &bad).is_err());
        }
    }
}

#[cfg(test)]
mod properties;
