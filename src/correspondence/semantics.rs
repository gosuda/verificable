//! A second reading of the original scalar expressions. The equations in
//! Correspondence are unconditional, even for a guarded function. Only the
//! final contract in Check depends on a successful precondition.
mod lower;

use crate::{Error, Selected, input::Input};
use lower::{Function, Kind};
use std::fmt::Write;

pub(crate) struct Generated {
    pub(crate) source: String,
    pub(crate) audit: String,
    pub(crate) names: Vec<String>,
}

const OPTIONS: &str = r#"open Aeneas.Std
set_option autoImplicit false
set_option maxHeartbeats 4000000
set_option maxRecDepth 4096
set_option linter.unusedVariables false
set_option linter.unusedSimpArgs false
"#;

impl Function {
    fn ty(&self, kind: Kind) -> String {
        match kind {
            Kind::Bool => "Bool".to_owned(),
            Kind::Word => format!("U{}", self.width),
            Kind::Literal => unreachable!("a signature always has a concrete type"),
        }
    }

    fn emit(&self, name: &str, source: &mut String, audit: &mut String) {
        let ns = format!("Verificable.Semantics.Subjects.«{name}»");
        let original = format!("_root_.Verificable.Source.«{name}»");
        let mut binders = String::new();
        let mut args = String::new();
        for (i, arg) in self.arguments.iter().enumerate() {
            write!(binders, " (v{i} : {})", self.ty(*arg)).unwrap();
            write!(args, " v{i}").unwrap();
        }
        let result = self.ty(self.result);
        let word = self.width;
        writeln!(source, "\nnamespace {ns}\n{OPTIONS}").unwrap();
        for (part, expr) in [
            ("body", Some(&self.body)),
            ("pre", self.pre.as_ref()),
            ("post", Some(&self.post)),
        ] {
            let Some(term) = expr else { continue };
            let mut call = format!("_root_.subject.«{name}»");
            let ty = if part == "body" {
                &result
            } else {
                write!(call, ".{part}").unwrap();
                "Bool"
            };
            let mut params = binders.clone();
            let mut xs = args.clone();
            if part == "post" {
                write!(params, " (ret : {result})").unwrap();
                xs.push_str(" ret");
            }
            writeln!(
                source,
                r#"def {part}{params} : Expr .U{word} {ty} :=
  {term}

theorem {part}_compile{params} : compile ({part}{xs}) = {original}.{part}{xs} := by
  simp only [{part}, compile, Bin.compile, literal, U{word}.ofNat, UScalar.ofNat,
    UScalar.ofNatCore, {original}.{part},
    Aeneas.Std.bind_ok, Aeneas.Std.bind_assoc, Aeneas.Std.bind_pure, Verificable.Source.bind_if]

theorem {part}_iff{params} (o : Outcome {ty}) :
    Eval ({part}{xs}) o ↔ {call}{xs} = o.toRustM := by
  rw [eval_iff_compile, {part}_compile, {original}.{part}_eq]
"#
            )
            .unwrap();
        }
        writeln!(source, "end {ns}").unwrap();

        writeln!(audit, "\nnamespace {ns}\n{OPTIONS}").unwrap();
        let guarded = self.pre.is_some();
        let conclusion = format!("∃ r, Eval (body{args}) (.ok r) ∧ Eval (post{args} r) (.ok true)");
        writeln!(audit, "theorem correct{binders} :").unwrap();
        if guarded {
            writeln!(
                audit,
                "    Eval (pre{args}) (.ok true) → {conclusion} := by
  apply transfer (pre{args}) (body{args}) (post{args})
  simp only [pre_compile, body_compile, post_compile]"
            )
            .unwrap();
        } else {
            writeln!(
                audit,
                "    {conclusion} := by
  apply transfer (.bool true) (body{args}) (post{args}) _ (.bool true)
  intro _
  simp only [body_compile, post_compile]"
            )
            .unwrap();
        }
        writeln!(audit, "  exact {original}.correct{args}\n\nend {ns}").unwrap();
        writeln!(
            audit,
            "run_cmd Verificable.auditSemantics `subject.{name} {} {guarded}",
            self.arguments.len()
        )
        .unwrap();
    }
}

pub(super) fn append(
    file: &syn::File,
    input: &Input<'_>,
    selected: &[Selected],
    mut source: String,
) -> Generated {
    let mut names = Vec::new();
    let mut audit = String::new();
    for (i, target) in input.targets.iter().enumerate() {
        if selected.get(i).is_some_and(|s| s.method.is_some()) {
            continue;
        }
        // The ordinary source check already required a unique free function.
        let Some(function) = file.items.iter().find_map(|item| match item {
            syn::Item::Fn(f) if f.sig.ident == target.name => Function::read(f, target, input.mode),
            _ => None,
        }) else {
            continue;
        };
        if names.is_empty() {
            source.push('\n');
            source.push_str(include_str!("../../lean/Semantics.lean"));
            audit.push('\n');
            audit.push_str(include_str!("../../lean/SemanticsAudit.lean"));
        }
        function.emit(&target.name, &mut source, &mut audit);
        names.push(target.name.clone());
    }
    Generated {
        source,
        audit,
        names,
    }
}

pub(crate) fn audited(names: &[String], log: &str) -> Result<(), Error> {
    let observed = log
        .lines()
        .filter(|line| line.trim_start().starts_with("VERIFICABLE SEMANTICS"));
    if !observed.eq(names
        .iter()
        .map(|name| format!("VERIFICABLE SEMANTICS subject.{name}")))
    {
        return Err(Error::Evidence(
            "missing or unexpected expression semantics audit".into(),
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
