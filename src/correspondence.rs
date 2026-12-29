//! Interpret the original Rust, including contracts, in a separate Lean
//! module. The only links to the extraction are the left sides of the
//! theorems, explicit unfolding hints, and the data types checked by state.
//! The temporary crate is never the input to this interpreter.
mod eval;
mod state;
mod types;

use crate::{
    Error, Mode, Selected,
    input::{Input, Target},
};
use eval::Eval;
use std::fmt::Write;
use syn::{Expr, FnArg, Item, Stmt, Type};

/// Names in the symbolic store are Rust places. Their initial values and the
/// final postcondition inputs are projections of positional Lean binders.
struct Model<'a> {
    attrs: &'a [syn::Attribute],
    block: &'a syn::Block,
    inputs: Vec<String>,
    bindings: Vec<(String, String, String)>,
    output: String,
    result: String,
    writes: Vec<String>,
    post_inputs: Vec<String>,
    post_bindings: Vec<(String, String, String)>,
    post_result: String,
    unfold: Vec<String>,
}

fn model<'a>(
    file: &'a syn::File,
    name: &str,
    selection: Option<&Selected>,
) -> Result<Model<'a>, String> {
    if let Some(s) = selection {
        if s.extracted != name {
            return Err("wrong extracted name in selection".into());
        }
        if s.method.is_some() {
            return state::method(file, s);
        }
        if s.name != name {
            return Err("wrong free function in selection".into());
        }
    }
    let mut functions = file.items.iter().filter_map(|item| match item {
        Item::Fn(f) if f.sig.ident == name => Some(f),
        _ => None,
    });
    let (Some(f), None) = (functions.next(), functions.next()) else {
        return Err("missing or ambiguous source function".into());
    };
    if matches!(f.sig.inputs.first(), Some(FnArg::Typed(p)) if matches!(&*p.ty, Type::Reference(_)))
    {
        state::reference(f)
    } else {
        state::scalar_function(f)
    }
}

fn contracts(
    model: &Model<'_>,
    mode: Mode,
    requires: bool,
) -> Result<(Option<String>, String), String> {
    let (mut pre, mut post) = (None, None);
    for attr in model.attrs {
        let path = attr.path();
        if path.is_ident("doc") {
            continue;
        }
        if path.segments.len() != 2 || path.segments[0].ident != "hax_lib" {
            return Err("unknown source attribute".into());
        }
        match path.segments[1].ident.to_string().as_str() {
            "requires" if pre.is_none() => {
                let e = attr.parse_args::<Expr>().map_err(|e| e.to_string())?;
                pre = Some(Eval::predicate(model, &e, None)?);
            }
            "ensures" if post.is_none() => {
                let e = attr
                    .parse_args::<syn::ExprClosure>()
                    .map_err(|e| e.to_string())?;
                if e.inputs.len() != 1 {
                    return Err("expected one result binder".into());
                }
                post = Some(Eval::predicate(model, &e.body, e.inputs.first())?);
            }
            _ => return Err("unexpected source contract".into()),
        }
    }
    if pre.is_some() != requires || post.is_some() != (mode == Mode::Contracts) {
        return Err("source contracts do not match the requested proof".into());
    }
    Ok((pre, post.unwrap_or_else(|| "  RustM.ok true".into())))
}

// Call a separately related source definition. Read arguments in syntax
// order, including repetitions, not from the direct-call audit plan.
fn call(model: &Model<'_>, edge: &(String, Vec<usize>)) -> Result<(String, String), String> {
    let [Stmt::Expr(Expr::Call(c), None)] = model.block.stmts.as_slice() else {
        return Err("missing source call".into());
    };
    let Expr::Path(path) = &*c.func else {
        return Err("expected a direct source call".into());
    };
    let callee = path.path.get_ident().ok_or("indirect source call")?;
    if callee != &edge.0 || c.args.len() != edge.1.len() {
        return Err("inconsistent source call".into());
    }
    let mut args = Vec::new();
    for (expr, &index) in c.args.iter().zip(&edge.1) {
        let Expr::Path(path) = expr else {
            return Err("expected a source parameter".into());
        };
        let arg = path.path.get_ident().ok_or("qualified source argument")?;
        let (position, (_, _, value)) = model
            .bindings
            .iter()
            .enumerate()
            .find(|(_, (key, _, _))| arg == key)
            .ok_or("unbound source argument")?;
        if position != index {
            return Err("inconsistent direct-call parameter".into());
        }
        args.push(value.as_str());
    }
    let function = format!("_root_.Verificable.Source.«{callee}».body");
    Ok((
        format!("  {function} {}", args.join(" ")),
        format!("{function}_eq"),
    ))
}

fn equation(
    script: &mut String,
    name: &str,
    model: &Model<'_>,
    part: &str,
    rhs: &str,
    hints: &[String],
) {
    let mut binders = Vec::new();
    let mut args = Vec::new();
    let mut bind = |prefix: &str, types: &[String]| {
        for (i, ty) in types.iter().enumerate() {
            binders.push(format!("({prefix}{i} : {ty})"));
            args.push(format!("{prefix}{i}"));
        }
    };
    bind("v", &model.inputs);
    if part == "post" {
        bind("p", &model.post_inputs);
    }
    let result = if part == "body" {
        &model.output
    } else {
        "Bool"
    };
    let mut path = format!("subject.{name}");
    if part != "body" {
        write!(path, ".{part}").unwrap();
    }
    let symbol = format!("«{name}».{part}");
    let mut unfold = vec![format!("_root_.{path}"), symbol.clone()];
    unfold.extend_from_slice(hints);
    writeln!(
        script,
        "\ndef {symbol} {} : RustM {result} :=\n{rhs}",
        binders.join(" ")
    )
    .unwrap();
    writeln!(
        script,
        "\ntheorem {symbol}_eq : _root_.{path} = {symbol} := by\n  funext {}",
        args.join(" ")
    )
    .unwrap();
    if part == "post" && !model.writes.is_empty() {
        let components: Vec<_> = (0..=model.writes.len()).map(|i| format!("r{i}")).collect();
        writeln!(script, "  rcases p0 with ⟨{}⟩", components.join(", ")).unwrap();
    }
    writeln!(
        script,
        r#"  relate_source "{path}" [{}]"#,
        unfold.join(", ")
    )
    .unwrap();
}

fn target_script(
    file: &syn::File,
    input: &Input<'_>,
    target: &Target,
    selected: Option<&Selected>,
    script: &mut String,
) -> Result<(), String> {
    let name = &target.name;
    let mut model = model(file, name, selected)?;
    if model.inputs.len() != target.arity || model.inputs.is_empty() {
        return Err("source arity differs from the proof plan".into());
    }
    if let Some(method) = selected.filter(|s| s.method.is_some()) {
        script.push_str(&state::layout(file, method)?);
    }
    let (pre, post) = contracts(&model, input.mode, target.requires)?;
    let body = if let Some(edge) = input.direct_calls.get(name) {
        let (rhs, hint) = call(&model, edge)?;
        model.unfold.push(hint);
        rhs
    } else {
        if target.scalar_loop.is_some() {
            model.unfold.push(format!("_root_.subject.{name}_loop"));
            model
                .unfold
                .push(format!("_root_.subject.{name}_loop.body"));
        }
        Eval::body(&model, target.scalar_loop.is_some())?
    };
    equation(script, name, &model, "body", &body, &model.unfold);
    if let Some(pre) = pre {
        equation(script, name, &model, "pre", &pre, &[]);
    }
    equation(script, name, &model, "post", &post, &[]);
    Ok(())
}

pub(crate) fn script(
    original: &str,
    input: &Input<'_>,
    selected: &[Selected],
) -> Result<String, Error> {
    let file = syn::parse_file(original)?;
    if input.targets.is_empty() || (!selected.is_empty() && input.targets.len() != selected.len()) {
        return Err(Error::Evidence(
            "inconsistent source correspondence inventory".into(),
        ));
    }
    let mut script = String::from(include_str!("../lean/Source.lean"));
    script.push_str(
        r#"
namespace Verificable.Source
set_option autoImplicit false
set_option maxHeartbeats 4000000
set_option maxRecDepth 4096
set_option linter.unusedVariables false
set_option linter.unusedSimpArgs false
"#,
    );
    // Direct helpers have no further callees. Emit them before callers even
    // if the Rust definition comes later in the file.
    let mut order: Vec<_> = input.targets.iter().enumerate().collect();
    order.sort_by_key(|(_, t)| input.direct_calls.contains_key(&t.name));
    for (i, t) in order {
        target_script(&file, input, t, selected.get(i), &mut script).map_err(|why| {
            Error::Evidence(format!(
                "unsupported source correspondence for {}: {why}",
                t.name
            ))
        })?;
    }
    script.push_str("\nend Verificable.Source\n");
    Ok(script)
}

pub(crate) fn compiled(targets: &[Target], log: &str) -> Result<(), Error> {
    let mut expected = Vec::new();
    for t in targets {
        let part = |suffix: &str| format!("VERIFICABLE RELATED subject.{}{suffix}", t.name);
        expected.push(part(""));
        expected.push(part(".post"));
        if t.requires {
            expected.push(part(".pre"));
        }
    }
    let mut seen: Vec<_> = log.lines().collect();
    seen.sort_unstable();
    expected.sort_unstable();
    if expected.is_empty() || seen != expected {
        return Err(Error::Evidence(
            "missing or unexpected source correspondence proofs".into(),
        ));
    }
    Ok(())
}

pub(crate) fn audited(targets: &[Target], log: &str) -> Result<(), Error> {
    for kind in ["SPEC", "CORRESPONDENCE"] {
        let prefix = format!("VERIFICABLE {kind} ");
        let mut seen: Vec<_> = log.lines().filter(|s| s.starts_with(&prefix)).collect();
        let mut expected: Vec<_> = targets
            .iter()
            .map(|t| format!("{prefix}subject.{}", t.name))
            .collect();
        seen.sort_unstable();
        expected.sort_unstable();
        if expected.is_empty() || seen != expected {
            return Err(Error::Evidence(format!(
                "missing or unexpected {kind} audit records"
            )));
        }
    }
    Ok(())
}
