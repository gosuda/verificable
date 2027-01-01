//! Check both the declarations and the meaning of the structure projections.
//! In particular a reordering of two fields of the same type leaves the Lean
//! constructor type unchanged.
use super::{Method, Record, enum_name, field_type};
use std::collections::HashSet;

fn domain(ty: &str) -> String {
    format!("`{}", ty.trim_start_matches("_root_."))
}

// A whole-receiver getter can only read scalars, but its input domain
// includes every variant and payload of the reachable same-file enums.
fn declarations<'a>(
    file: &'a syn::File,
    receiver: &Record<'a>,
) -> Result<(String, String), String> {
    let mut types = Vec::new();
    let mut structures = Vec::new();
    let mut records = vec![receiver];
    let mut declared = HashSet::new();
    while let Some(record) = records.pop() {
        let owner = &record.owner;
        if !declared.insert(owner) {
            continue;
        }
        let mut names = Vec::new();
        let mut fields = Vec::new();
        for field in &record.fields {
            names.push(format!("`{}", field.name));
            fields.push(domain(&field.ty));
            records.extend(field.nested.as_ref());
        }
        structures.push(format!("(`subject.{owner}, #[{}])", names.join(", ")));
        types.push(format!(
            "(`subject.{owner}, #[(`subject.{owner}.mk, #[{}])])",
            fields.join(", ")
        ));
    }
    let mut pending = receiver
        .fields
        .iter()
        .filter_map(|f| f.enumeration)
        .collect::<Vec<_>>();
    let mut seen = HashSet::new();
    while let Some(e) = pending.pop() {
        if !seen.insert(&e.ident) {
            continue;
        }
        let name = enum_name(&e.ident);
        let mut constructors = Vec::new();
        for variant in &e.variants {
            let label = enum_name(&variant.ident);
            let mut args = Vec::new();
            for field in &variant.fields {
                let (ty, nested) = field_type(file, &field.ty)?;
                pending.extend(nested);
                args.push(domain(&ty));
            }
            constructors.push(format!("(`subject.{name}.{label}, #[{}])", args.join(", ")));
        }
        types.push(format!("(`subject.{name}, #[{}])", constructors.join(", ")));
    }
    Ok((structures.join(",\n      "), types.join(",\n      ")))
}

// A fresh variable per scalar *occurrence* makes swapping two equal-typed
// fields observable, even when both finish with the same projection.
#[derive(Default)]
struct Layout {
    binders: Vec<String>,
    values: Vec<String>,
    projections: Vec<String>,
}

impl Layout {
    fn construct(&mut self, record: &Record<'_>, base: &str) -> String {
        let mut args = Vec::new();
        let owner = &record.owner;
        for field in &record.fields {
            let projection = format!("_root_.subject.{owner}.{} {base}", field.name);
            if let Some(child) = &field.nested {
                let nested = self.construct(child, &format!("({projection})"));
                args.push(format!("({nested})"));
            } else {
                let arg = format!("s{}", self.values.len());
                self.binders.push(format!("({arg} : {})", field.ty));
                self.projections.push(projection);
                self.values.push(arg.clone());
                args.push(arg);
            }
        }
        format!("_root_.subject.{owner}.mk {}", args.join(" "))
    }
}

pub(super) fn check(
    file: &syn::File,
    method: &Method<'_>,
    extracted: &str,
) -> Result<String, String> {
    let (structures, declarations) = declarations(file, &method.receiver)?;
    let mut layout = Layout::default();
    let constructor = layout.construct(&method.receiver, "s");
    let binders = layout.binders.join(" ");
    let values = layout.values.join(", ");
    let projections = layout.projections.join(", ");
    Ok(format!(
        r#"
open Lean in
run_cmd do
  let env ← getEnv
  let structures : Array (Name × Array Name) :=
    #[{structures}]
  for (owner, fields) in structures do
    let label := owner.getString!
    let some info := getStructureInfo? env owner
      | throwError "missing source structure {{label}}"
    unless info.fieldNames == fields do throwError "wrong field order for {{label}}"
    for fld in fields do
      unless env.isProjectionFn (owner ++ fld) do throwError "missing projection for {{label}}"
  let types : Array (Name × Array (Name × Array Name)) :=
    #[{declarations}]
  for (ty, cs) in types do
    let some (.inductInfo decl) := env.checked.get.find? ty
      | throwError "missing type {{ty}}"
    unless decl.ctors.toArray == cs.map Prod.fst do throwError "wrong constructors for {{ty}}"
    for (ctor, args) in cs do
      let some (.ctorInfo defn) := env.checked.get.find? ctor
        | throwError "missing constructor {{ctor}}"
      let mut sig := defn.type
      for domain in args do
        unless sig.isForall && sig.bindingDomain!.isConstOf domain do
          throwError "wrong field type for {{ctor}}"
        sig := sig.bindingBody!
      unless sig.isConstOf ty do throwError "wrong constructor for {{ctor}}"

theorem layout_{extracted} {binders} :
    (let s := {constructor}
     ({projections})) = ({values}) := rfl
"#
    ))
}
