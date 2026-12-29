//! Check both the declarations and the meaning of the structure projections.
//! In particular a reordering of two fields of the same type leaves the Lean
//! constructor type unchanged.
use super::{Method, enum_name, field_type};
use std::collections::HashSet;

fn domain(ty: &str) -> String {
    format!("`{}", ty.trim_start_matches("_root_."))
}

// A whole-receiver getter can only read scalars, but its input domain
// includes every variant and payload of the reachable same-file enums.
fn declarations<'a>(file: &'a syn::File, method: &Method<'a>) -> Result<String, String> {
    let fields = method
        .fields
        .iter()
        .map(|f| domain(&f.ty))
        .collect::<Vec<_>>();
    let mut types = vec![format!(
        "(owner, #[(owner ++ `mk, #[{}])])",
        fields.join(", ")
    )];
    let mut pending = method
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
    Ok(types.join(",\n      "))
}

pub(super) fn check(
    file: &syn::File,
    method: &Method<'_>,
    extracted: &str,
) -> Result<String, String> {
    let owner = &method.owner;
    let fields = &method.fields;
    let names = fields
        .iter()
        .map(|f| format!("`{}", f.name))
        .collect::<Vec<_>>()
        .join(", ");
    let declarations = declarations(file, method)?;
    let binders = fields
        .iter()
        .enumerate()
        .map(|(i, f)| format!("(s{i} : {})", f.ty))
        .collect::<Vec<_>>()
        .join(" ");
    let args = (0..fields.len())
        .map(|i| format!("s{i}"))
        .collect::<Vec<_>>();
    let constructor = args.join(" ");
    let values = args.join(", ");
    let projections = fields
        .iter()
        .map(|f| format!("_root_.subject.{owner}.{} s", f.name))
        .collect::<Vec<_>>()
        .join(", ");
    Ok(format!(
        r#"
open Lean in
run_cmd do
  let env ← getEnv
  let owner := `subject.{owner}
  let some info := getStructureInfo? env owner
    | throwError "missing source structure {owner}"
  let fields := #[{names}]
  unless info.fieldNames == fields do throwError "wrong field order for {owner}"
  for fld in fields do
    unless env.isProjectionFn (owner ++ fld) do throwError "missing projection for {owner}"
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
    (let s := _root_.subject.{owner}.mk {constructor}
     ({projections})) = ({values}) := rfl
"#
    ))
}
