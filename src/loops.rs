//! One unsigned counter, optionally paired with a decreasing balance.
//! A plan proposes an invariant and a measure, never a result. The
//! interpreter reads the original Rust again for source correspondence.
mod balance;

use crate::input::{scalar, simple_name};
use syn::{BinOp, Expr, FnArg, Ident, ItemFn, Lit, Local, Pat, ReturnType, Stmt};

#[derive(Debug, PartialEq, Eq)]
struct Parameter {
    position: usize,
    name: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Start {
    Argument(Parameter),
    Literal(u64),
}

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Plan {
    width: String,
    bound: Parameter,
    updates: Updates,
}

#[derive(Debug, PartialEq, Eq)]
enum Updates {
    Counter {
        start: Start,
        ascending: bool,
        step: u64,
    },
    Balance(balance::Steps),
}

fn literal(expr: &Expr, ty: &Ident) -> Option<u64> {
    let Expr::Lit(lit) = expr else { return None };
    let Lit::Int(n) = &lit.lit else { return None };
    if !lit.attrs.is_empty() || !(n.suffix().is_empty() || ty == n.suffix()) {
        return None;
    }
    match ty.to_string().as_str() {
        "u8" => n.base10_parse::<u8>().ok().map(u64::from),
        "u16" => n.base10_parse::<u16>().ok().map(u64::from),
        "u32" => n.base10_parse::<u32>().ok().map(u64::from),
        "u64" => n.base10_parse().ok(),
        _ => None,
    }
}

fn mutable<'a>(local: &'a Local, ty: &Ident) -> Option<(&'a Ident, &'a Expr)> {
    let pat = match &local.pat {
        Pat::Type(p) if p.attrs.is_empty() && scalar(&p.ty)? == ty => &*p.pat,
        pat => pat,
    };
    let Pat::Ident(id) = pat else { return None };
    let init = local.init.as_ref()?;
    if !local.attrs.is_empty()
        || local.modifiers.require_empty().is_err()
        || !id.attrs.is_empty()
        || id.by_ref.is_some()
        || id.mutability.is_none()
        || id.subpat.is_some()
        || init.diverge.is_some()
    {
        return None;
    }
    Some((&id.ident, &init.expr))
}

/// The ordinary input checks still validate attributes, signature and
/// contracts. Do not extend their expression grammar to allow mutation.
pub(crate) fn analyze(f: &ItemFn) -> Option<Plan> {
    let [
        Stmt::Local(local),
        rest @ ..,
        Stmt::Expr(Expr::While(w), _),
        Stmt::Expr(result, None),
    ] = f.block.stmts.as_slice()
    else {
        return None;
    };
    let ReturnType::Type(_, out) = &f.sig.output else {
        return None;
    };
    let ty = scalar(out)?;
    let (index, init) = mutable(local, ty)?;
    let Expr::Binary(test) = &*w.cond else {
        return None;
    };
    if ty == "bool" || w.label.is_some() || !w.attrs.is_empty() || !test.attrs.is_empty() {
        return None;
    }
    let result = simple_name(result)?;
    // Exactly the bound and (optionally) starting value, both by value.
    // Looking up the identifiers also records the original parameter order.
    if !(1..=2).contains(&f.sig.inputs.len()) {
        return None;
    }
    let mut args = Vec::new();
    for arg in &f.sig.inputs {
        let FnArg::Typed(arg) = arg else { return None };
        let Pat::Ident(p) = &*arg.pat else {
            return None;
        };
        if scalar(&arg.ty)? != ty || p.ident == *index || args.contains(&p.ident) {
            return None;
        }
        args.push(p.ident.clone());
    }
    let parameter = |expr: &Expr| {
        let arg = simple_name(expr)?;
        Some(Parameter {
            position: args.iter().position(|x| x == arg)?,
            name: arg.to_string(),
        })
    };
    let bound = parameter(&test.right)?;
    let width = ty.to_string().to_ascii_uppercase();
    if let [Stmt::Local(other)] = rest {
        if args.len() != 1 || literal(init, ty)? != 0 {
            return None;
        }
        let steps = balance::analyze(ty, index, other, test, &w.body, result)?;
        return Some(Plan {
            width,
            bound,
            updates: Updates::Balance(steps),
        });
    }
    let [Stmt::Expr(Expr::Binary(update), _)] = w.body.stmts.as_slice() else {
        return None;
    };
    let ascending = match (&test.op, &update.op) {
        (BinOp::Lt(_), BinOp::AddAssign(_)) => true,
        (BinOp::Gt(_), BinOp::SubAssign(_)) => false,
        _ => return None,
    };
    if !rest.is_empty()
        || !update.attrs.is_empty()
        || simple_name(&test.left)? != index
        || simple_name(&update.left)? != index
        || result != index
    {
        return None;
    }
    let start = if args.len() == 1 {
        Start::Literal(literal(init, ty)?)
    } else {
        let start = parameter(init)?;
        if start == bound {
            return None;
        }
        Start::Argument(start)
    };
    Some(Plan {
        width,
        bound,
        updates: Updates::Counter {
            start,
            ascending,
            step: literal(&update.right, ty)?,
        },
    })
}

impl Plan {
    /// The initial interval includes both endpoints even when the guard is
    /// initially false. Each continuation must stay in it and strictly reduce
    /// the natural distance to the bound. The original postcondition governs
    /// the done branch, and an overflowing update is still a failure.
    pub fn proof(&self, name: &str, requires: bool) -> String {
        let pre = if requires { "\n  intro loopPre" } else { "" };
        let bound = format!("«{}».val", self.bound.name);
        let (start, ascending) = match &self.updates {
            Updates::Balance(steps) => return steps.proof(name, pre, &bound),
            Updates::Counter {
                start, ascending, ..
            } => (start, ascending),
        };
        let start = match start {
            Start::Argument(p) => format!("«{}».val", p.name),
            Start::Literal(n) => n.to_string(),
        };
        let (invariant, distance, initial) = if *ascending {
            (
                format!("{start} ≤ loopIndex.val ∧ loopIndex.val ≤ _root_.Nat.max {start} {bound}"),
                format!("{bound} - loopIndex.val"),
                "⟨Nat.le_refl _, Nat.le_max_left _ _⟩",
            )
        } else {
            (
                format!("_root_.Nat.min {start} {bound} ≤ loopIndex.val ∧ loopIndex.val ≤ {start}"),
                format!("loopIndex.val - {bound}"),
                "⟨Nat.min_le_left _ _, Nat.le_refl _⟩",
            )
        };
        format!(
            r#"{pre}
  unfold _root_.subject.{name}_loop
  apply Aeneas.Std.loop_spec (fun loopIndex => {invariant})
    Nat.lt (fun loopIndex => {distance}) Nat.lt_wfRel.wf
  · exact {initial}
  intro loopIndex loopInv
  unfold _root_.subject.{name}_loop.body
  dsimp only [Aeneas.Std.PostCond.okAssertion, Aeneas.Std.PostCond.failAssertion,
    Aeneas.Std.PostCond.div, Std.Do.PostCond.noThrow, Std.Do.ExceptConds.false]"#
        )
    }

    pub fn audit(&self, name: &str) -> String {
        let (start, ascending, step) = match &self.updates {
            Updates::Balance(steps) => return steps.audit(name, &self.width),
            Updates::Counter {
                start,
                ascending,
                step,
            } => (start, ascending, step),
        };
        let (argument, start) = match start {
            Start::Argument(p) => (true, p.position as u64),
            Start::Literal(n) => (false, *n),
        };
        format!(
            "run_cmd Verificable.auditLoop `subject.{name} \"{}\" {} {argument} {start} {ascending} {step}",
            self.width, self.bound.position
        )
    }
}

#[cfg(test)]
mod tests {
    use crate::{input, proof};

    const F: &str = "#[hax_lib::ensures(|r| r == end || r == start)]
        fn walk(end:u16,start:u16)->u16 { let mut j = start; while j > end { j -= 1; } j }";
    const HAX: &str = "@[spec]\ntheorem walk.spec.proof («end» start : Std.U16) :
        walk.spec «end» start := by sorry";

    #[test]
    fn keeps_the_original_obligation_and_records_the_decreasing_measure() {
        let input = input::parse(F).unwrap();
        let (script, audit) =
            proof::scripts_for(&input.targets, HAX, &[], &input.direct_calls).unwrap();
        assert!(script.contains(
            "theorem walk.spec.proof («end» start : Std.U16) : walk.spec «end» start := by"
        ));
        assert!(script.contains("loopIndex.val - «end».val"));
        assert!(script.contains("Nat.lt_wfRel.wf"));
        assert!(script.contains("_root_.subject.walk_loop.body"));
        assert!(audit.contains("Verificable.auditLoop `subject.walk \"U16\" 0 true 1 false 1"));
        assert!(!audit.contains("Verificable.auditLeaf"));
    }

    #[test]
    fn requires_exactly_the_expected_loop_audit() {
        let input = input::parse(F).unwrap();
        let trace = "VERIFICABLE GOALS walk 1\nVERIFICABLE CLOSED walk hax_mvcgen 1 1 vrml\n\
                     [vrml.ladder] discharged by grind\n";
        let check = |records: &str| {
            let audit = format!(
                "VERIFICABLE CHECKED subject.walk.spec.proof propext\nVERIFICABLE SPEC subject.walk\nVERIFICABLE CORRESPONDENCE subject.walk\n{records}"
            );
            proof::checked(input.mode, &input.targets, trace, &audit).is_ok()
        };
        let record = "VERIFICABLE LOOP subject.walk\n";
        assert!(check(record));
        assert!(!check(""));
        assert!(!check(&record.repeat(2)));
        assert!(!check("VERIFICABLE LOOP subject.other\n"));
    }

    #[test]
    fn rejects_extraction_name_collisions_and_overlapping_call_plans() {
        let source = format!("{F}\n#[hax_lib::ensures(|r| r == n)] fn walk_loop(n:u16)->u16{{n}}");
        let input = input::parse(&source).unwrap();
        let template = format!(
            "{HAX}\n@[spec]\ntheorem walk_loop.spec.proof (n : Std.U16) : walk_loop.spec n := by sorry"
        );
        assert!(proof::scripts_for(&input.targets, &template, &[], &input.direct_calls).is_err());
        let source = source.replace("walk_loop(n:u16)", "caller(n:u16,y:u16)");
        let mut other = input::parse(&source).unwrap();
        let template = template
            .replace("walk_loop", "caller")
            .replace("(n :", "(n y :")
            .replace("caller.spec n :=", "caller.spec n y :=");
        other.direct_calls.insert(
            "caller".into(),
            crate::input::calls::sites(
                &syn::parse_str("fn caller(n:u16,y:u16)->u16{walk(n,y)}").unwrap(),
            )
            .unwrap(),
        );
        assert!(proof::scripts_for(&other.targets, &template, &[], &other.direct_calls).is_err());
    }
}
