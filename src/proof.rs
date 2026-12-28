use crate::{Error, Theorem, input::Target};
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
    let mut lines = template.lines().map(str::trim);
    let mut statements = Vec::new();
    while let Some(line) = lines.next() {
        if !line.starts_with("theorem ") {
            continue;
        }
        let mut statement = line.to_owned();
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
        || template.lines().filter(|l| l.trim() == "@[spec]").count() != targets.len()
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
        writeln!(
            script,
            r#"
{statement} := by
  unfold subject.{name}.spec subject.{name}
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

/// Require positive, per-declaration evidence in addition to the exit code.
pub(crate) fn checked(targets: &[Target], log: &str) -> Result<Vec<Theorem>, Error> {
    let records: Vec<_> = log
        .lines()
        .filter(|line| line.starts_with("VERIFICABLE "))
        .collect();
    if targets.is_empty() || records.len() != 2 * targets.len() {
        return Err(Error::Evidence(
            "missing or unexpected Lean audit records".into(),
        ));
    }
    let mut proofs = Vec::new();
    for target in targets {
        let name = &target.name;
        let goals = format!("VERIFICABLE GOALS {name} ");
        let conditions = records
            .iter()
            .find_map(|line| line.strip_prefix(&goals))
            .and_then(|n| n.parse::<usize>().ok())
            .filter(|n| *n != 0)
            .ok_or_else(|| Error::Evidence(format!("missing residual goals for {name}")))?;
        let theorem = format!("subject.{name}.spec.proof");
        let marker = format!("VERIFICABLE CHECKED {theorem} ");
        let axioms = records
            .iter()
            .find_map(|line| line.strip_prefix(&marker))
            .ok_or_else(|| Error::Evidence(format!("missing axiom audit for {theorem}")))?;
        let mut allowed = Vec::new();
        for ax in axioms.split_terminator(',') {
            if !matches!(ax, "propext" | "Classical.choice" | "Quot.sound") {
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
    Ok(proofs)
}
