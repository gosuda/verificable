//! Check both the declarations and the meaning of the structure projections.
//! In particular a reordering of two fields of the same type leaves the Lean
//! constructor type unchanged.
use super::Method;

pub(super) fn check(method: &Method<'_>, extracted: &str) -> String {
    let owner = &method.owner;
    let fields = &method.fields;
    let names = fields
        .iter()
        .map(|f| format!("`{}", f.name))
        .collect::<Vec<_>>()
        .join(", ");
    let domains = fields
        .iter()
        .map(|f| format!("`{}", f.ty.trim_start_matches("_root_.")))
        .collect::<Vec<_>>()
        .join(", ");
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
    format!(
        r#"
open Lean in
run_cmd do
  let env ← getEnv
  let owner := `subject.{owner}
  let some info := getStructureInfo? env owner
    | throwError "missing source structure {owner}"
  let fields := #[{names}]
  unless info.fieldNames == fields do throwError "wrong field order for {owner}"
  let some (.ctorInfo ctor) := env.checked.get.find? (owner ++ `mk)
    | throwError "missing constructor for {owner}"
  let mut ty := ctor.type
  for fld in fields, domain in #[{domains}] do
    unless ty.isForall && ty.bindingDomain!.isConstOf domain do
      throwError "wrong field type for {owner}"
    unless env.isProjectionFn (owner ++ fld) do throwError "missing projection for {owner}"
    ty := ty.bindingBody!
  unless ty.isConstOf owner do throwError "wrong constructor for {owner}"

theorem layout_{extracted} {binders} :
    (let s := _root_.subject.{owner}.mk {constructor}
     ({projections})) = ({values}) := rfl
"#
    )
}
