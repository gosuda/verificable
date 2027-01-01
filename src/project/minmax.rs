//! The pinned hax model has cmp.min and cmp.max but omits the corresponding
//! names on primitive Ord instances. Supply only the selected names through
//! the external model hook. Leave the generated functions and specs intact.
//! The hook lives in Subject.Assumptions but contains only definitions and
//! proved theorems. Replay that module separately from the subject proofs.
use crate::{
    Error,
    input::minmax::{self, Plan, Step},
    process::Runner,
};
use serde_json::{Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Write as _,
    fs::{self, File},
    io::Write as _,
    path::Path,
};

const MODEL: &str = "Subject/Assumptions/FunsExternal.lean";

pub(super) struct Inventory(BTreeMap<String, Plan>);

impl Inventory {
    pub(super) fn read(source: &str) -> Result<Self, Error> {
        let mut plans = BTreeMap::new();
        for item in syn::parse_file(source)?.items {
            if let syn::Item::Fn(f) = item
                && let Some(plan) = minmax::analyze(&f)?
            {
                plans.insert(f.sig.ident.to_string(), plan);
            }
        }
        Ok(Self(plans))
    }

    fn model(&self) -> String {
        let mut source = String::from(include_str!("../../lean/MinMax.lean"));
        source.push_str("\nopen Aeneas.Std Std.Do Verificable.MinMax\n");
        let mut seen = BTreeSet::new();
        for plan in self.0.values() {
            let ty = plan.lean_width();
            for method in plan.methods() {
                if !seen.insert((plan.width, method)) {
                    continue;
                }
                let instance = format!("CoreModels.core.{ty}.Insts.CoreCmpOrd");
                let rule = format!("{}{method}", &plan.width[..1]);
                let (less, other) = if method == "min" {
                    ("y", "x")
                } else {
                    ("x", "y")
                };
                writeln!(
                    source,
                    r#"
abbrev {instance}.{method} := CoreModels.core.cmp.{method} {instance}

theorem Verificable.MinMax.{ty}_{method}_eq (x y : {ty}) :
    {instance}.{method} x y = if y < x then RustM.ok {less} else RustM.ok {other} :=
  {rule} x y

@[spec] theorem Verificable.MinMax.{ty}_{method} (x y : {ty}) :
    ⦃ ⌜ True ⌝ ⦄ {instance}.{method} x y
    ⦃ ⇓ r => ⌜ r = if y < x then {less} else {other} ⌝ ⦄ := by
  rw [{ty}_{method}_eq, triple_iff_exists_ok]
  split <;> simp"#
                )
                .unwrap();
            }
        }
        source
    }

    pub(super) fn seed(&self, lean: &Path) -> Result<(), Error> {
        if !self.0.is_empty() {
            fs::create_dir_all(lean.join("Subject/Assumptions"))?;
            File::create_new(lean.join(MODEL))?.write_all(self.model().as_bytes())?;
        }
        Ok(())
    }

    pub(super) fn confirm(&self, lean: &Path) -> Result<(), Error> {
        if !self.0.is_empty() && fs::read_to_string(lean.join(MODEL))? != self.model() {
            return Err(Error::Evidence("inconsistent integer Ord model".into()));
        }
        Ok(())
    }

    // Check what rustc actually selected on each occurrence. Do not identify
    // a method by the spelling of its name or the generated Lean text.
    pub(super) fn check(&self, krate: &Value) -> Result<(), Error> {
        if self.0.is_empty() {
            return Ok(());
        }
        let mut integers = Integers::default();
        integers
            .collect(krate)
            .ok_or_else(|| Error::Evidence("ambiguous hax integer types".into()))?;
        let mut checked = BTreeSet::new();
        for f in krate["fun_decls"].as_array().into_iter().flatten() {
            let path = &f["item_meta"]["name"];
            let Some(name) = path[1]["Ident"][0].as_str() else {
                continue;
            };
            let Some(plan) = self.0.get(name) else {
                continue;
            };
            if path != &json!([{"Ident": ["subject", 0]}, {"Ident": [name, 0]}]) {
                continue;
            }
            if f["item_meta"]["is_local"] != true
                || !checked.insert(name)
                || sites(krate, &integers, f, plan).is_none()
            {
                return Err(Error::Evidence(format!(
                    "hax did not confirm the primitive Ord implementation, types and evaluation order for {name}"
                )));
            }
        }
        if checked.len() != self.0.len() {
            return Err(Error::Evidence("missing integer method extraction".into()));
        }
        Ok(())
    }

    pub(super) fn replay(
        &self,
        lean: &Path,
        runner: &Runner<'_>,
        lock: Option<&File>,
    ) -> Result<(), Error> {
        if !self.0.is_empty() {
            let log = runner.run_with_lock(
                lean,
                "minmax-replay",
                "lake",
                &[
                    "env",
                    "leanchecker",
                    "-v",
                    "Subject.Assumptions.FunsExternal",
                ],
                lock,
            )?;
            self.confirm(lean)?;
            if !log
                .lines()
                .eq(["replaying Subject.Assumptions.FunsExternal"])
            {
                return Err(Error::Evidence("missing integer Ord model replay".into()));
            }
        }
        Ok(())
    }
}

// Charon interns types and constants across the entire crate. The first
// occurrence can be in a different declaration from the method or its caller.
#[derive(Default)]
struct Integers<'a> {
    types: BTreeMap<u64, &'a Value>,
    constants: BTreeMap<u64, &'a Value>,
}

impl<'a> Integers<'a> {
    fn collect(&mut self, value: &'a Value) -> Option<()> {
        match value {
            Value::Array(items) => items.iter().try_for_each(|v| self.collect(v)),
            Value::Object(fields) => {
                if let Some([id, data]) = fields
                    .get("Value")
                    .and_then(Value::as_array)
                    .map(Vec::as_slice)
                    && let Some(id) = id.as_u64()
                {
                    let ty = &data["Scalar"]["Integer"];
                    if ty.is_object() && self.types.insert(id, ty).is_some() {
                        return None;
                    }
                    if data[0]["Integer"].is_object()
                        && self.constants.insert(id, &data[1]).is_some()
                    {
                        return None;
                    }
                }
                fields.values().try_for_each(|v| self.collect(v))
            }
            _ => Some(()),
        }
    }

    fn operand_type<'b>(&'b self, arg: &'b Value) -> Option<&'b Value> {
        if let Some(place) = arg.get("Move") {
            return place.get("ty");
        }
        if let Some(place) = arg.get("Copy") {
            return place[0].get("ty");
        }
        let constant = arg.get("Const")?;
        let id = constant["Value"][0]
            .as_u64()
            .or_else(|| constant["Deduplicated"].as_u64())?;
        self.constants.get(&id).copied()
    }
}

// Straight-line operands have a single left-to-right sequence of checked
// operations and calls. A missing, repeated or reordered step fails closed.
fn sites(krate: &Value, integers: &Integers<'_>, f: &Value, plan: &Plan) -> Option<()> {
    let statements = f["body"]["Structured"]["body"]["statements"].as_array()?;
    let (last, statements) = statements.split_last()?;
    if last["kind"] != "Return" {
        return None;
    }
    let mut steps = plan.steps.iter();
    let sign = if plan.width.starts_with('i') {
        "Signed"
    } else {
        "Unsigned"
    };
    let ty = &f["signature"]["output"];
    if *integers.types.get(&ty["Deduplicated"].as_u64()?)? != &json!({(sign): plan.lean_width()}) {
        return None;
    }
    for statement in statements {
        let kind = statement["kind"].as_object()?;
        if kind.len() != 1 {
            return None;
        }
        let (tag, data) = kind.iter().next()?;
        match tag.as_str() {
            "StorageLive" | "StorageDead" | "Borrowck" => {}
            "Assign" => {
                let [place, value] = data.as_array()?.as_slice() else {
                    return None;
                };
                if place["ty"] != *ty {
                    return None;
                }
                if value.get("Use").is_some() {
                    continue;
                }
                let [op, x, y] = value["BinaryOp"].as_array()?.as_slice() else {
                    return None;
                };
                let Step::Checked(expected) = steps.next()? else {
                    return None;
                };
                if op[*expected] != "Panic"
                    || integers.operand_type(x)? != ty
                    || integers.operand_type(y)? != ty
                {
                    return None;
                }
            }
            "Call" => {
                let Step::Ord(method) = steps.next()? else {
                    return None;
                };
                check_method(krate, integers, data, ty, method)?;
            }
            _ => return None,
        }
    }
    steps.next().is_none().then_some(())
}

fn index(id: &Value) -> Option<usize> {
    usize::try_from(id.as_u64()?).ok()
}

// Follow the call's function id through its impl and trait, down to the
// rustc diagnostic item on the exact Ord method. Both inputs and the
// returned value must have the primitive type established from the source.
fn check_method(
    krate: &Value,
    integers: &Integers<'_>,
    site: &Value,
    ty: &Value,
    method: &str,
) -> Option<()> {
    let call = &site["call"];
    let id = index(&call["func"]["Regular"]["kind"]["Fun"])?;
    let callee = krate["fun_decls"].get(id)?;
    let src = &callee["src"]["TraitImpl"];
    let impl_id = index(&src["impl_ref"]["id"])?;
    let implementation = krate["trait_impls"].get(impl_id)?;
    let ord_id = index(&src["trait_ref"]["id"])?;
    let ord = krate["trait_decls"].get(ord_id)?;
    let item = index(&src["item_id"])?;
    let [receiver, argument] = call["args"].as_array()?.as_slice() else {
        return None;
    };
    if callee["item_meta"]["is_local"] != false
        || callee["def_id"] != id
        || callee["item_meta"]["name"]
            != json!([
                {"Ident":["core",0]}, {"Ident":["cmp",0]}, {"Ident":["impls",0]},
                {"Impl":{"Trait":impl_id}}, {"Ident":[method,0]}
            ])
        || ord["item_meta"]["is_local"] != false
        || ord["def_id"] != ord_id
        || ord["item_meta"]["name"]
            != json!([
                {"Ident":["core",0]}, {"Ident":["cmp",0]}, {"Ident":["Ord",0]}
            ])
        || ord["methods"][item]["skip_binder"]["item_meta"]["diagnostic_item"]
            != format!("cmp_ord_{method}")
        || implementation["item_meta"]["is_local"] != false
        || implementation["def_id"] != impl_id
        || implementation["methods"][item]["skip_binder"]["id"] != id
        || implementation["impl_trait"] != src["trait_ref"]
        || src["trait_ref"]["generics"]["types"] != json!([ty])
        || callee["signature"]["output"] != *ty
        || callee["signature"]["inputs"] != json!([ty, ty])
        || site["dest"]["ty"] != *ty
        || integers.operand_type(receiver)? != ty
        || integers.operand_type(argument)? != ty
    {
        return None;
    }
    Some(())
}

#[cfg(test)]
mod tests;
